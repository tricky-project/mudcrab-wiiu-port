//! Sound effects: dragons (roars near and far, wings, landing, fire breath), fireballs
//! exploding, doors and Helgen's gate, the prisoner cart and its horse. Found by name in the
//! base game's sound archive ("Skyrim - Sounds.bsa"), converted to Ogg Vorbis with FFmpeg.
//!
//! Output: `<output>/sfx/<kind>_<n>.ogg` (a few variations per kind) and `sfx/sources.txt`,
//! which says which of Skyrim's files each one came from.

use crate::bsa::Archive;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Stats {
    pub converted: usize,
    pub reused: usize,
    pub kinds: Vec<(String, usize)>,
    pub missing: Vec<String>,
    pub errors: Vec<String>,
}

/// A kind of sound: every word in `all`, at least one of `any` (when given), none of `not`.
struct Kind {
    name: &'static str,
    all: &'static [&'static str],
    any: &'static [&'static str],
    not: &'static [&'static str],
    max: usize,
}

const KINDS: &[Kind] = &[
    Kind { name: "dragon_roar_far", all: &["dragon"], any: &["roardistant", "roar_distant", "distant", "roarlod", "far"], not: &["wing", "foot"], max: 3 },
    Kind { name: "dragon_roar", all: &["dragon", "roar"], any: &[], not: &["distant", "lod", "far"], max: 4 },
    Kind { name: "dragon_wings", all: &["dragon"], any: &["wing", "flap"], not: &[], max: 4 },
    Kind { name: "dragon_land", all: &["dragon"], any: &["land", "impact"], not: &["wing"], max: 3 },
    Kind { name: "dragon_breath", all: &["dragon"], any: &["breath", "fire", "flame"], not: &["frost", "ice"], max: 3 },
    Kind { name: "dragon_breath", all: &["shout"], any: &["fire", "flame"], not: &["frost", "ice"], max: 3 },
    Kind { name: "dragon_shout", all: &["dragon", "shout"], any: &[], not: &["frost", "ice"], max: 3 },
    Kind { name: "explosion", all: &[], any: &["explosion", "explode"], not: &["frost", "ice", "shock", "lightning"], max: 4 },
    Kind { name: "gate_open", all: &[], any: &["gate", "portcullis"], not: &["close"], max: 2 },
    Kind { name: "door_open", all: &["door", "open"], any: &["wood", "drs", "door"], not: &["gate", "portcullis", "metal", "dwemer"], max: 3 },
    Kind { name: "door_close", all: &["door", "close"], any: &["wood", "drs", "door"], not: &["gate", "portcullis", "metal", "dwemer"], max: 3 },
    Kind { name: "cart", all: &[], any: &["cart", "carriage", "wagon"], not: &[], max: 3 },
    Kind { name: "horse", all: &["horse"], any: &["walk", "hoof", "foot", "step"], not: &["run"], max: 4 },
    Kind { name: "fire_loop", all: &["fire"], any: &["lp", "loop", "crackle", "large", "big"], not: &["shout", "spell", "mag"], max: 2 },
    // Creatures: their warning (when they notice you), attacks, hurt and death.
    Kind { name: "bear_aggro", all: &["/bear/"], any: &["aggro", "warn", "roar", "growl"], not: &["death", "foot", "step"], max: 2 },
    Kind { name: "bear_attack", all: &["/bear/", "attack"], any: &[], not: &["foot", "step"], max: 2 },
    Kind { name: "bear_hurt", all: &["/bear/"], any: &["injur", "hurt", "pain", "hit"], not: &["foot", "step"], max: 2 },
    Kind { name: "bear_death", all: &["/bear/", "death"], any: &[], not: &[], max: 1 },
    Kind { name: "spider_aggro", all: &["spider"], any: &["aggro", "warn", "hiss", "idle"], not: &["death", "foot", "step"], max: 2 },
    Kind { name: "spider_attack", all: &["spider"], any: &["attack", "bite", "spit"], not: &["foot", "step"], max: 2 },
    Kind { name: "spider_hurt", all: &["spider"], any: &["injur", "hurt", "pain", "hit"], not: &["foot", "step"], max: 2 },
    Kind { name: "spider_death", all: &["spider", "death"], any: &[], not: &[], max: 1 },
    Kind { name: "draugr_aggro", all: &["draugr"], any: &["aggro", "warn", "breath", "taunt", "idle"], not: &["death", "foot", "step"], max: 2 },
    Kind { name: "draugr_attack", all: &["draugr", "attack"], any: &[], not: &["foot", "step"], max: 2 },
    Kind { name: "draugr_death", all: &["draugr", "death"], any: &[], not: &[], max: 1 },
    Kind { name: "skeever_aggro", all: &["skeever"], any: &["aggro", "warn", "idle"], not: &["death", "foot", "step"], max: 1 },
    Kind { name: "skeever_attack", all: &["skeever", "attack"], any: &[], not: &["foot", "step"], max: 1 },
    Kind { name: "skeever_death", all: &["skeever", "death"], any: &[], not: &[], max: 1 },
    Kind { name: "fire_burst", all: &["fire"], any: &["ignite", "whoosh", "burst", "flare"], not: &["loop", "lp"], max: 1 },
    Kind { name: "wolf_aggro", all: &["/wolf/"], any: &["aggro", "growl", "bark", "howl"], not: &["death", "foot", "step"], max: 2 },
    Kind { name: "wolf_death", all: &["/wolf/", "death"], any: &[], not: &[], max: 1 },
    // The player's own footsteps, as Skyrim plays them: its "FSTPlayer" sets, by ground (earth,
    // grass, stone, wood, snow), by pace (walk, run, sprint) and, with armour on, the light
    // armour versions (`_a`; walking has none, so walking in armour uses the plain set).
    Kind { name: "fst_dirt_walk", all: &["/fst/player/dirt/walk/"], any: &["/walk/l/", "/walk/r/"], not: &[], max: 4 },
    Kind { name: "fst_dirt_run", all: &["/fst/player/dirt/run/"], any: &["/run/l/", "/run/r/"], not: &[], max: 4 },
    Kind { name: "fst_dirt_sprint", all: &["/fst/player/dirt/sprint/"], any: &["/sprint/l/", "/sprint/r/"], not: &[], max: 4 },
    Kind { name: "fst_dirt_run_a", all: &["/fst/player/dirt/run/armorlight/"], any: &["/l/", "/r/"], not: &[], max: 4 },
    Kind { name: "fst_dirt_sprint_a", all: &["/fst/player/dirt/sprint/armorlight/"], any: &["/l/", "/r/"], not: &[], max: 4 },
    Kind { name: "fst_grass_walk", all: &["/fst/player/grass/walk/"], any: &["/walk/l/", "/walk/r/"], not: &[], max: 4 },
    Kind { name: "fst_grass_run", all: &["/fst/player/grass/run/"], any: &["/run/l/", "/run/r/"], not: &[], max: 4 },
    Kind { name: "fst_grass_sprint", all: &["/fst/player/grass/sprint/"], any: &["/sprint/l/", "/sprint/r/"], not: &[], max: 4 },
    Kind { name: "fst_grass_run_a", all: &["/fst/player/grass/run/armorlight/"], any: &["/l/", "/r/"], not: &[], max: 4 },
    Kind { name: "fst_grass_sprint_a", all: &["/fst/player/grass/sprint/armorlight/"], any: &["/l/", "/r/"], not: &[], max: 4 },
    Kind { name: "fst_stone_walk", all: &["/fst/player/stonesolid/walk/"], any: &["/walk/l/", "/walk/r/"], not: &[], max: 4 },
    Kind { name: "fst_stone_run", all: &["/fst/player/stonesolid/run/"], any: &["/run/l/", "/run/r/"], not: &[], max: 4 },
    Kind { name: "fst_stone_sprint", all: &["/fst/player/stonesolid/sprint/"], any: &["/sprint/l/", "/sprint/r/"], not: &[], max: 4 },
    Kind { name: "fst_stone_run_a", all: &["/fst/player/stonesolid/run/armorlight/"], any: &["/l/", "/r/"], not: &[], max: 4 },
    Kind { name: "fst_stone_sprint_a", all: &["/fst/player/stonesolid/sprint/armorlight/"], any: &["/l/", "/r/"], not: &[], max: 4 },
    Kind { name: "fst_wood_walk", all: &["/fst/player/wood/walk/"], any: &["/walk/l/", "/walk/r/"], not: &[], max: 4 },
    Kind { name: "fst_wood_run", all: &["/fst/player/wood/run/"], any: &["/run/l/", "/run/r/"], not: &[], max: 4 },
    Kind { name: "fst_wood_sprint", all: &["/fst/player/wood/sprint/"], any: &["/sprint/l/", "/sprint/r/"], not: &[], max: 4 },
    Kind { name: "fst_wood_run_a", all: &["/fst/player/wood/run/armorlight/"], any: &["/l/", "/r/"], not: &[], max: 4 },
    Kind { name: "fst_wood_sprint_a", all: &["/fst/player/wood/sprint/armorlight/"], any: &["/l/", "/r/"], not: &[], max: 4 },
    Kind { name: "fst_snow_walk", all: &["/fst/player/snow/walk/"], any: &["/walk/l/", "/walk/r/"], not: &[], max: 4 },
    Kind { name: "fst_snow_run", all: &["/fst/player/snow/run/"], any: &["/run/l/", "/run/r/"], not: &[], max: 4 },
    Kind { name: "fst_snow_sprint", all: &["/fst/player/snow/sprint/"], any: &["/sprint/l/", "/sprint/r/"], not: &[], max: 4 },
    Kind { name: "fst_snow_run_a", all: &["/fst/player/snow/run/armorlight/"], any: &["/l/", "/r/"], not: &[], max: 4 },
    Kind { name: "fst_snow_sprint_a", all: &["/fst/player/snow/sprint/armorlight/"], any: &["/l/", "/r/"], not: &[], max: 4 },
    // Swords: Skyrim's one-handed blade swings, its blade striking flesh, and blows on a guard.
    Kind { name: "swing_heavy", all: &["/wpn/swing/blade/medium/"], any: &[], not: &[], max: 2 },
    Kind { name: "swing", all: &["/wpn/swing/blade/medium/"], any: &[], not: &[], max: 3 },
    Kind { name: "hit_flesh", all: &["/wpn/impact/blade/flesh/"], any: &[], not: &[], max: 3 },
    Kind { name: "block_hit", all: &["/wpn/block/"], any: &["/block/blade/", "/block/shield/l/"], not: &["2hand"], max: 3 },
    Kind { name: "flames", all: &["/mag/"], any: &["flames", "firebolt", "flame"], not: &["impact", "hit"], max: 2 },
    // The other spells' streams, and the shouts (round 22).
    Kind { name: "frost_cast", all: &["/mag/destruction/frostbitedragon/"], any: &["fire_lpm", "explosion_01"], not: &[], max: 2 },
    Kind { name: "shock_cast", all: &["/mag/shock/"], any: &["concentration_bolt", "ff_fire"], not: &[], max: 3 },
    Kind { name: "heal_cast", all: &["/mag/restoration/"], any: &["concentration_fire", "ff_fire"], not: &["turnundead"], max: 2 },
    Kind { name: "shout_force", all: &["/shout/"], any: &["unrelentingforce"], not: &[], max: 3 },
    Kind { name: "shout_fire", all: &["/voc/shout/fx/firebreath/"], any: &[], not: &[], max: 2 },
    Kind { name: "shout_fail", all: &["/mag/", "failshout"], any: &[], not: &[], max: 1 },
    Kind { name: "shout_frost", all: &["/voc/shout/fx/frostbreath/"], any: &["voc_shout_fx", "release"], not: &[], max: 2 },
    // The interface: a new quest's chime, an objective, moving and choosing in menus.
    Kind { name: "quest_new", all: &["/ui/", "quest"], any: &["new", "start"], not: &["complete", "fail"], max: 1 },
    Kind { name: "objective", all: &["/ui/"], any: &["objective", "quest_update", "questupdate"], not: &["complete", "fail"], max: 1 },
    Kind { name: "ui_move", all: &["/ui/"], any: &["focus", "scroll", "highlight"], not: &["map", "book"], max: 1 },
    Kind { name: "ui_ok", all: &["/ui/"], any: &["menu_ok", "accept", "_ok", "select"], not: &["map", "book", "cancel"], max: 1 },
];

fn archives(data: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(data)
        .map(|d| d.filter_map(Result::ok).map(|e| e.path()).collect())
        .unwrap_or_default();
    found.retain(|p| {
        let n = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
        n.starts_with("skyrim - ") && n.ends_with(".bsa") && (n.contains("sound") || n.contains("misc"))
    });
    found.sort();
    found
}

fn matches(path: &str, k: &Kind) -> bool {
    let p = path.to_ascii_lowercase();
    k.all.iter().all(|w| p.contains(w)) && (k.any.is_empty() || k.any.iter().any(|w| p.contains(w))) && !k.not.iter().any(|w| p.contains(w))
}

pub fn write_sounds(data: &Path, output: &Path) -> Result<Stats, String> {
    let dir = output.join("sfx");
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let temp = std::env::temp_dir().join("wiiu-pack-sfx");
    fs::create_dir_all(&temp).map_err(|e| format!("{}: {e}", temp.display()))?;
    let mut stats = Stats { converted: 0, reused: 0, kinds: Vec::new(), missing: Vec::new(), errors: Vec::new() };

    // Every sound effect in the archives: (archive, entry, path, size).
    let mut all: Vec<(PathBuf, usize, String, usize)> = Vec::new();
    for path in archives(data) {
        let Ok(arc) = Archive::open(&path) else { continue };
        for (i, e) in arc.entries.iter().enumerate() {
            if e.path.starts_with("sound/fx/") && (e.path.ends_with(".wav") || e.path.ends_with(".xwm")) {
                all.push((path.clone(), i, e.path.clone(), e.size as usize));
            }
        }
    }
    if all.is_empty() {
        return Err(format!("no sound effects found in {} (\"Skyrim - Sounds.bsa\")", data.display()));
    }
    all.sort_by(|a, b| a.2.cmp(&b.2));

    let previous: std::collections::HashMap<String, String> = fs::read_to_string(dir.join("sources.txt"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once('\t').map(|(a, b)| (a.to_string(), b.to_string())))
        .collect();
    let mut sources = String::new();
    let mut produced = std::collections::HashSet::new();
    let mut taken: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for k in KINDS {
        let have = *taken.get(k.name).unwrap_or(&0);
        if have >= k.max {
            continue;
        }
        // Short sounds first (whole roars, single flaps), skipping very long ambient loops.
        let mut cands: Vec<&(PathBuf, usize, String, usize)> = all.iter().filter(|e| matches(&e.2, k) && e.3 < 1_500_000).collect();
        cands.sort_by_key(|e| e.3);
        let mut n = have;
        for (archive_path, index, name, _) in cands.into_iter().take(k.max - have) {
            let out_name = format!("{}_{:02}.ogg", k.name, n + 1);
            let out = dir.join(&out_name);
            sources.push_str(&format!("{out_name}\t{name}\n"));
            produced.insert(out_name.clone());
            n += 1;
            if previous.get(&out_name).is_some_and(|p| p == name) && out.is_file() {
                stats.reused += 1;
                continue;
            }
            let arc = Archive::open(archive_path)?;
            let bytes = match arc.read(&arc.entries[*index]) {
                Ok(b) => b,
                Err(e) => {
                    stats.errors.push(e);
                    continue;
                }
            };
            let ext = if name.ends_with(".wav") { "wav" } else { "xwm" };
            let input = temp.join(format!("sfx.{ext}"));
            fs::write(&input, &bytes).map_err(|e| format!("{}: {e}", input.display()))?;
            // Mono 32 kHz: the console pans it to where it happens.
            let result = Command::new("ffmpeg")
                .args(["-nostdin", "-y", "-loglevel", "error", "-i"])
                .arg(&input)
                .args(["-vn", "-ac", "1", "-ar", "32000", "-c:a", "libvorbis", "-q:a", "3"])
                .arg(&out)
                .output();
            match result {
                Ok(o) if o.status.success() => stats.converted += 1,
                Ok(o) => {
                    let _ = fs::remove_file(&out);
                    stats.errors.push(format!("ffmpeg could not convert {name}: {}", String::from_utf8_lossy(&o.stderr).trim()));
                }
                Err(e) => return Err(format!("ffmpeg failed ({e}); install it (winget install Gyan.FFmpeg)")),
            }
        }
        taken.insert(k.name, n);
    }
    for k in KINDS {
        let n = *taken.get(k.name).unwrap_or(&0);
        if !stats.kinds.iter().any(|(name, _)| name == k.name) {
            if n == 0 {
                stats.missing.push(k.name.to_string());
            }
            stats.kinds.push((k.name.to_string(), n));
        }
    }
    if let Ok(entries) = fs::read_dir(&dir) {
        for e in entries.filter_map(Result::ok) {
            let file = e.file_name().to_string_lossy().to_string();
            if file.ends_with(".ogg") && !produced.contains(&file) && !file.starts_with("fanfare_") {
                let _ = fs::remove_file(e.path());
            }
        }
    }
    fs::write(dir.join("sources.txt"), sources).map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(&temp);
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_dragon_sounds_by_name() {
        let roar = &KINDS[1];
        assert!(matches("sound/fx/npc/dragon/roar/npc_dragon_roar_01.wav", roar));
        assert!(!matches("sound/fx/npc/dragon/roar/npc_dragon_roardistant_01.wav", roar));
        assert!(matches("sound/fx/npc/dragon/roar/npc_dragon_roardistant_01.wav", &KINDS[0]));
        assert!(matches("sound/fx/npc/dragon/wingflap/npc_dragon_wingflap_01.wav", &KINDS[2]));
        assert!(!matches("sound/fx/fst/stone/fst_stone_walk_01.wav", &KINDS[7]));
    }

    #[test]
    fn footsteps_come_from_the_players_own_sets() {
        let kind = |n: &str| KINDS.iter().find(|k| k.name == n).unwrap();
        assert!(matches("sound/fx/fst/player/dirt/walk/l/fst_dirt_walk_player_01.wav", kind("fst_dirt_walk")));
        assert!(!matches("sound/fx/fst/dirt/walk/l/fst_dirt_walk_01.wav", kind("fst_dirt_walk")));
        assert!(matches("sound/fx/fst/player/stonesolid/run/r/fst_player_stonesolid_run_05.wav", kind("fst_stone_run")));
        assert!(!matches("sound/fx/fst/player/stonesolid/run/armorlight/r/fst_player_stonesolid_run_armorlight_04.wav", kind("fst_stone_run")));
        assert!(matches("sound/fx/fst/player/stonesolid/run/armorlight/r/fst_player_stonesolid_run_armorlight_04.wav", kind("fst_stone_run_a")));
        assert!(!matches("sound/fx/fst/player/stonesolid/run/barefoot/r/fst_player_barefoot_stonesolid_run_06.wav", kind("fst_stone_run")));
        assert!(matches("sound/fx/wpn/swing/blade/medium/fx_swing_blade_medium_04.wav", kind("swing")));
    }
}
