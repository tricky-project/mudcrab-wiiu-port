//! Finding the player's own game files and checking what they have: which version, which
//! downloadable content. The only place the installer names the game.

use std::fs;
use std::path::{Path, PathBuf};

pub const GAME_NAME: &str = "The Elder Scrolls V: Skyrim Special Edition";
const STEAM_APP_ID: &str = "489830";
const DEFAULT_INSTALL_DIR: &str = "Skyrim Special Edition";

/// The add-ons the full pack draws on (the base game's own updates and the three expansions).
pub const MASTERS: [(&str, &str); 5] = [
    ("Skyrim.esm", "Base game"),
    ("Update.esm", "Official update"),
    ("Dawnguard.esm", "Dawnguard"),
    ("HearthFires.esm", "Hearthfire"),
    ("Dragonborn.esm", "Dragonborn"),
];

#[derive(Clone, Debug, Default)]
pub struct GameInfo {
    pub data: PathBuf,
    /// The game executable's file version (a.b.c.d).
    pub version: Option<[u16; 4]>,
    pub edition: String,
    pub masters: Vec<(&'static str, &'static str, bool)>,
    /// Creation Club files (the Anniversary Edition's extra content).
    pub creations: usize,
    pub voices: bool,
    pub problems: Vec<String>,
    pub warnings: Vec<String>,
}

impl GameInfo {
    pub fn usable(&self) -> bool {
        self.problems.is_empty()
    }
    pub fn version_text(&self) -> String {
        match self.version {
            Some(v) => format!("{}.{}.{}.{}", v[0], v[1], v[2], v[3]),
            None => "unknown".into(),
        }
    }
}

fn find_ci(dir: &Path, name: &str) -> Option<PathBuf> {
    let direct = dir.join(name);
    if direct.exists() {
        return Some(direct);
    }
    fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(name)))
}

/// The `Data` folder a chosen folder means: itself, or its `Data` subfolder.
pub fn data_dir_of(path: &Path) -> Option<PathBuf> {
    if find_ci(path, "Skyrim.esm").is_some() {
        return Some(path.to_path_buf());
    }
    let nested = find_ci(path, "Data")?;
    find_ci(&nested, "Skyrim.esm").map(|_| nested)
}

/// The file version in a Windows executable's version resource (VS_FIXEDFILEINFO).
pub fn exe_version(bytes: &[u8]) -> Option<[u16; 4]> {
    const SIG: [u8; 4] = [0xBD, 0x04, 0xEF, 0xFE];
    let at = bytes.windows(4).position(|w| w == SIG)?;
    let u32_at = |o: usize| bytes.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let ms = u32_at(at + 8)?;
    let ls = u32_at(at + 12)?;
    Some([(ms >> 16) as u16, (ms & 0xFFFF) as u16, (ls >> 16) as u16, (ls & 0xFFFF) as u16])
}

/// Everything the installer reports about a game folder.
pub fn inspect(data: &Path) -> GameInfo {
    let mut info = GameInfo { data: data.to_path_buf(), ..Default::default() };
    let root = data.parent().unwrap_or(data);
    for (file, label) in MASTERS {
        info.masters.push((file, label, find_ci(data, file).is_some()));
    }
    if find_ci(data, "Skyrim.esm").is_none() {
        info.problems.push("This folder has no Skyrim.esm: choose the game's folder (or its Data folder).".into());
    }
    for (file, label, present) in &info.masters {
        if !present && *file != "Skyrim.esm" {
            info.warnings.push(format!("{label} ({file}) is missing: the places it adds are left out."));
        }
    }
    info.creations = fs::read_dir(data)
        .map(|d| {
            d.flatten()
                .filter(|e| {
                    let n = e.file_name().to_string_lossy().to_ascii_lowercase();
                    n.starts_with("cc") && (n.ends_with(".esm") || n.ends_with(".esl"))
                })
                .count()
        })
        .unwrap_or(0);
    info.voices = fs::read_dir(data)
        .map(|d| d.flatten().any(|e| e.file_name().to_string_lossy().to_ascii_lowercase().starts_with("skyrim - voices")))
        .unwrap_or(false);
    if !info.voices {
        info.warnings.push("No voice archive was found: conversations will be subtitles only.".into());
    }
    if find_ci(root, "SkyrimVR.exe").is_some() {
        info.problems.push("This is the VR edition, which is not supported. Use the Special or Anniversary Edition.".into());
    } else if find_ci(root, "TESV.exe").is_some() && find_ci(root, "SkyrimSE.exe").is_none() {
        info.problems.push("This is the original 2011 edition, which is not supported. Use the Special or Anniversary Edition.".into());
    }
    let exe = find_ci(root, "SkyrimSE.exe");
    info.version = exe.as_ref().and_then(|p| fs::read(p).ok()).and_then(|b| exe_version(&b));
    let gog = find_ci(root, "goggame-1711230643.info").is_some() || find_ci(root, "goggame-1162721350.info").is_some();
    let store = if gog { "GOG" } else if exe.is_some() { "Steam" } else { "unknown store" };
    info.edition = match info.version {
        Some(v) if v[0] == 1 && v[1] == 5 => format!("Special Edition 1.5 ({store})"),
        Some(v) if v[0] == 1 && v[1] == 6 => {
            if info.creations >= 50 {
                format!("Anniversary Edition ({store})")
            } else {
                format!("Special Edition, Anniversary update ({store})")
            }
        }
        Some(_) => format!("Special Edition ({store})"),
        None => "version not found".into(),
    };
    match info.version {
        Some(v) if v[0] == 1 && (v[1] < 5 || (v[1] == 5 && v[2] < 97)) => info
            .warnings
            .push("This version is older than any tested (1.5.97 and 1.6). Update the game if anything goes wrong.".into()),
        Some(v) if v[0] > 1 || v[1] > 6 => info
            .warnings
            .push("This version is newer than any tested. It will most likely work; if not, check for an installer update.".into()),
        None if exe.is_some() => info.warnings.push("The game's version could not be read.".into()),
        None => info.warnings.push("SkyrimSE.exe is not next to the Data folder: the version cannot be checked.".into()),
        _ => {}
    }
    info
}

/// Values of `"key" "value"` pairs in a Steam .vdf/.acf file.
pub fn vdf_values(contents: &str, key: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut chars = contents.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' {
            let mut s = String::new();
            while let Some(c) = chars.next() {
                match c {
                    '\\' => {
                        if let Some(n) = chars.next() {
                            s.push(n);
                        }
                    }
                    '"' => break,
                    _ => s.push(c),
                }
            }
            tokens.push(s);
        }
    }
    tokens.windows(2).filter(|w| w[0].eq_ignore_ascii_case(key)).map(|w| w[1].clone()).collect()
}

fn in_steam_library(library: &Path) -> Option<PathBuf> {
    let steamapps = library.join("steamapps");
    let manifest = steamapps.join(format!("appmanifest_{STEAM_APP_ID}.acf"));
    let dir = fs::read_to_string(manifest)
        .ok()
        .and_then(|c| vdf_values(&c, "installdir").into_iter().next())
        .unwrap_or_else(|| DEFAULT_INSTALL_DIR.into());
    data_dir_of(&steamapps.join("common").join(dir))
}

#[cfg(windows)]
fn registry_paths() -> Vec<(PathBuf, bool)> {
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    use winreg::RegKey;
    // (hive, key, value, is a Steam folder rather than the game's own)
    let keys = [
        (HKEY_CURRENT_USER, r"Software\Valve\Steam", "SteamPath", true),
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Valve\Steam", "InstallPath", true),
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\Valve\Steam", "InstallPath", true),
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Bethesda Softworks\Skyrim Special Edition", "installed path", false),
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\GOG.com\Games\1711230643", "path", false),
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\GOG.com\Games\1162721350", "path", false),
    ];
    keys.into_iter()
        .filter_map(|(hive, key, value, steam)| {
            let v: String = RegKey::predef(hive).open_subkey(key).ok()?.get_value(value).ok()?;
            Some((PathBuf::from(v), steam))
        })
        .collect()
}

#[cfg(not(windows))]
fn registry_paths() -> Vec<(PathBuf, bool)> {
    let mut out = Vec::new();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for p in [".local/share/Steam", ".steam/steam"] {
            out.push((home.join(p), true));
        }
    }
    out
}

/// Every game folder found on this PC (Steam libraries, GOG, the usual places), best first.
pub fn detect() -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();
    let mut push = |p: Option<PathBuf>| {
        if let Some(p) = p {
            if !found.iter().any(|f| f == &p) {
                found.push(p);
            }
        }
    };
    for (path, steam) in registry_paths() {
        if steam {
            let mut libraries = vec![path.clone()];
            if let Ok(c) = fs::read_to_string(path.join("steamapps").join("libraryfolders.vdf")) {
                libraries.extend(vdf_values(&c, "path").into_iter().map(PathBuf::from));
            }
            for lib in libraries {
                push(in_steam_library(&lib));
            }
        } else {
            push(data_dir_of(&path));
        }
    }
    // The usual places, on every drive.
    #[cfg(windows)]
    for letter in b'C'..=b'Z' {
        let drive = PathBuf::from(format!("{}:\\", letter as char));
        if !drive.exists() {
            continue;
        }
        for lib in ["Program Files (x86)\\Steam", "Program Files\\Steam", "SteamLibrary", "Steam", "Games\\Steam", "Games\\SteamLibrary"] {
            push(in_steam_library(&drive.join(lib)));
        }
        for gog in ["GOG Games\\Skyrim Anniversary Edition", "Program Files (x86)\\GOG Galaxy\\Games\\Skyrim Anniversary Edition"] {
            push(data_dir_of(&drive.join(gog)));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_version_resource() {
        let mut exe = vec![0u8; 100];
        exe.extend_from_slice(&[0xBD, 0x04, 0xEF, 0xFE, 0, 0, 1, 0]);
        exe.extend_from_slice(&((1u32 << 16) | 6).to_le_bytes());
        exe.extend_from_slice(&((1170u32 << 16) | 0).to_le_bytes());
        assert_eq!(exe_version(&exe), Some([1, 6, 1170, 0]));
    }

    #[test]
    fn reads_steam_library_folders() {
        let vdf = r#""libraryfolders" { "0" { "path" "C:\\Program Files (x86)\\Steam" } "1" { "path" "D:\\SteamLibrary" } }"#;
        assert_eq!(vdf_values(vdf, "path"), vec!["C:\\Program Files (x86)\\Steam", "D:\\SteamLibrary"]);
    }

    #[test]
    fn checks_a_game_folder() {
        let dir = std::env::temp_dir().join("mudcrab-installer-game-test");
        let data = dir.join("Data");
        let _ = fs::create_dir_all(&data);
        fs::write(data.join("Skyrim.esm"), b"x").unwrap();
        fs::write(data.join("Dawnguard.esm"), b"x").unwrap();
        let info = inspect(&data_dir_of(&dir).unwrap());
        assert!(info.usable());
        assert!(info.warnings.iter().any(|w| w.contains("Dragonborn")));
        assert!(info.warnings.iter().any(|w| w.contains("voice")));
    }
}
