//! Skyrim's soundtrack: found in the base game's BSA archives (Mudcrab's converter does not
//! extract music), converted from xWMA to Ogg Vorbis with FFmpeg for the Wii U to stream.
//!
//! Output: `<output>/music/title.ogg` (the main theme, when found), `explore_NN.ogg` (open
//! world) and `town_NN.ogg` (Whiterun).

use crate::bsa::Archive;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Stats {
    pub converted: usize,
    pub reused: usize,
    pub title: bool,
    pub errors: Vec<String>,
}

fn base_archives(data: &Path) -> Result<Vec<PathBuf>, String> {
    let mut found: Vec<PathBuf> = fs::read_dir(data)
        .map_err(|e| format!("{}: {e}", data.display()))?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
            name.starts_with("skyrim - ") && name.ends_with(".bsa")
        })
        .collect();
    found.sort();
    if found.is_empty() {
        return Err(format!("no \"Skyrim - *.bsa\" archives in {}; pass --skyrim-data <your Skyrim Data folder>", data.display()));
    }
    Ok(found)
}

fn ffmpeg_works() -> bool {
    Command::new("ffmpeg").arg("-version").output().map(|o| o.status.success()).unwrap_or(false)
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Title,
    Explore,
    Town,
    Combat,
    /// The opening's cart ride (MUS_Special_CartIntro).
    Cart,
    /// A quest done (MUS_LevelUp_01): a short fanfare, packed with the sound effects.
    Fanfare,
}

/// Exploration music for the open world, town music for the city, the main theme for menus.
fn wanted(path: &str) -> Option<Kind> {
    if !path.starts_with("music/") || !(path.ends_with(".xwm") || path.ends_with(".wav")) {
        return None;
    }
    let name = path.rsplit('/').next().unwrap_or("");
    if name.contains("maintheme") || name.contains("main_theme") || name.contains("mus_title") {
        return Some(Kind::Title);
    }
    if name.contains("cartintro") {
        return Some(Kind::Cart);
    }
    if name.starts_with("mus_levelup_01") {
        return Some(Kind::Fanfare);
    }
    if path.contains("/town/") {
        return Some(Kind::Town);
    }
    // Fights (Helgen's escape, the dragons): Skyrim's combat tracks, not its boss themes.
    if path.contains("/combat/") && !name.contains("boss") {
        return Some(Kind::Combat);
    }
    path.contains("/explore/").then_some(Kind::Explore)
}

pub fn write_music(data: &Path, output: &Path) -> Result<Stats, String> {
    if !ffmpeg_works() {
        return Err("ffmpeg was not found; install it (winget install Gyan.FFmpeg), open a new terminal, and run again".into());
    }
    let dir = output.join("music");
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let temp = std::env::temp_dir().join("wiiu-pack-music");
    fs::create_dir_all(&temp).map_err(|e| format!("{}: {e}", temp.display()))?;

    // tracks.txt remembers which Skyrim track each .ogg holds, so a file is only reused when it
    // still holds the same track (numbering shifts when the game data or this packer changes).
    let manifest_path = dir.join("tracks.txt");
    let previous: std::collections::HashMap<String, String> = fs::read_to_string(&manifest_path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once('\t').map(|(a, b)| (a.to_string(), b.to_string())))
        .collect();
    let mut manifest = String::new();
    let mut produced = std::collections::HashSet::new();
    let mut stats = Stats { converted: 0, reused: 0, title: false, errors: Vec::new() };
    let (mut explore, mut town, mut combat) = (0, 0, 0);
    let mut tracks = Vec::new();
    for path in base_archives(data)? {
        let archive = match Archive::open(&path) {
            Ok(a) => a,
            Err(e) => {
                stats.errors.push(e);
                continue;
            }
        };
        for (i, entry) in archive.entries.iter().enumerate() {
            if let Some(kind) = wanted(&entry.path) {
                if matches!(kind, Kind::Title | Kind::Cart | Kind::Fanfare) && tracks.iter().any(|(k, _, _, _): &(Kind, _, _, _)| *k == kind) {
                    continue; // one of each is enough
                }
                tracks.push((kind, path.clone(), i, entry.path.clone()));
            }
        }
    }
    let total = tracks.len();
    for (n, (kind, archive_path, index, name)) in tracks.into_iter().enumerate() {
        let is_title = kind == Kind::Title;
        let out_name = match kind {
            Kind::Title => "title.ogg".to_string(),
            Kind::Explore => {
                explore += 1;
                format!("explore_{explore:02}.ogg")
            }
            Kind::Town => {
                town += 1;
                format!("town_{town:02}.ogg")
            }
            Kind::Combat => {
                combat += 1;
                format!("combat_{combat:02}.ogg")
            }
            Kind::Cart => "cart.ogg".to_string(),
            Kind::Fanfare => "../sfx/fanfare_01.ogg".to_string(),
        };
        if kind == Kind::Fanfare {
            let _ = fs::create_dir_all(output.join("sfx"));
        }
        let out = dir.join(&out_name);
        manifest.push_str(&format!("{out_name}\t{name}\n"));
        produced.insert(out_name.clone());
        print!("\rconverting music: {}/{} ({})        ", n + 1, total, name.rsplit('/').next().unwrap_or(""));
        use std::io::Write;
        std::io::stdout().flush().ok();
        let same_track = previous.get(&out_name).is_some_and(|p| *p == name);
        if same_track && out.is_file() && fs::metadata(&out).map(|m| m.len() > 0).unwrap_or(false) {
            stats.reused += 1;
            stats.title |= is_title;
            continue;
        }
        let archive = Archive::open(&archive_path)?;
        let bytes = match archive.read(&archive.entries[index]) {
            Ok(b) => b,
            Err(e) => {
                stats.errors.push(e);
                continue;
            }
        };
        let ext = if name.ends_with(".wav") { "wav" } else { "xwm" };
        let input = temp.join(format!("track.{ext}"));
        fs::write(&input, &bytes).map_err(|e| format!("{}: {e}", input.display()))?;
        // 32 kHz stereo Vorbis keeps decoding cheap on the Wii U and files small (~1.5 MB/min).
        let result = Command::new("ffmpeg")
            .args(["-nostdin", "-y", "-loglevel", "error", "-i"])
            .arg(&input)
            .args(["-vn", "-ac", "2", "-ar", "32000", "-c:a", "libvorbis", "-q:a", "2"])
            .arg(&out)
            .output();
        match result {
            Ok(o) if o.status.success() => {
                stats.converted += 1;
                stats.title |= is_title;
            }
            Ok(o) => {
                let _ = fs::remove_file(&out);
                stats.errors.push(format!("ffmpeg could not convert {name}: {}", String::from_utf8_lossy(&o.stderr).trim()));
            }
            Err(e) => stats.errors.push(format!("ffmpeg failed on {name}: {e}")),
        }
    }
    if total > 0 {
        println!();
    }
    // Tracks from an earlier run that are no longer wanted would otherwise keep playing.
    if let Ok(entries) = fs::read_dir(&dir) {
        for e in entries.filter_map(Result::ok) {
            let file = e.file_name().to_string_lossy().to_string();
            if file.ends_with(".ogg") && !produced.contains(&file) {
                let _ = fs::remove_file(e.path());
            }
        }
    }
    fs::write(&manifest_path, manifest).map_err(|e| format!("{}: {e}", manifest_path.display()))?;
    let _ = fs::remove_dir_all(&temp);
    if stats.converted + stats.reused == 0 {
        return Err("no music tracks were found in the game's archives".into());
    }
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_exploration_music_and_the_main_theme() {
        assert_eq!(wanted("music/explore/mus_explore_day_01.xwm"), Some(Kind::Explore));
        assert_eq!(wanted("music/special/mus_maintheme.xwm"), Some(Kind::Title));
        assert_eq!(wanted("music/town/mus_town_day_01.xwm"), Some(Kind::Town));
        assert_eq!(wanted("music/combat/mus_combat_01.xwm"), Some(Kind::Combat));
        assert_eq!(wanted("music/combat/mus_combat_boss.xwm"), None);
        assert_eq!(wanted("music/special/mus_special_cartintro_01.xwm"), Some(Kind::Cart));
        assert_eq!(wanted("sound/fx/door.wav"), None);
    }
}
