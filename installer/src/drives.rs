//! Drives: the SD card to install to, and free space where the build happens.

use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Debug, PartialEq)]
pub struct Drive {
    pub root: PathBuf,
    pub label: String,
    pub filesystem: String,
    pub removable: bool,
    pub size: u64,
    pub free: u64,
}

impl Drive {
    pub fn name(&self) -> String {
        let label = if self.label.is_empty() { "No name" } else { &self.label };
        format!("{} ({label}) - {} free of {}", self.root.display(), gb(self.free), gb(self.size))
    }
    pub fn fat32(&self) -> bool {
        self.filesystem.eq_ignore_ascii_case("FAT32")
    }
}

pub fn gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / 1_000_000_000.0)
}

/// Hides the console window a command would otherwise flash up.
pub fn quiet(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

/// Parses `Get-Volume | ConvertTo-Json` (one object, or a list of them).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn parse_volumes(json: &str) -> Vec<Drive> {
    let v: serde_json::Value = match serde_json::from_str(json.trim()) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    let list = match v {
        serde_json::Value::Array(a) => a,
        o @ serde_json::Value::Object(_) => vec![o],
        _ => Vec::new(),
    };
    list.iter()
        .filter_map(|o| {
            let letter = o.get("DriveLetter")?.as_str()?;
            let letter = letter.chars().next()?;
            // DriveType is text ("Removable") or, from older PowerShell, a number (2 removable).
            let kind = o.get("DriveType").map(|d| d.as_str().map(|s| s.to_string()).unwrap_or_else(|| d.to_string())).unwrap_or_default();
            Some(Drive {
                root: PathBuf::from(format!("{letter}:\\")),
                label: o.get("FileSystemLabel").and_then(|s| s.as_str()).unwrap_or("").to_string(),
                filesystem: o.get("FileSystem").and_then(|s| s.as_str()).unwrap_or("").to_string(),
                removable: kind.eq_ignore_ascii_case("Removable") || kind == "2",
                size: o.get("Size").and_then(|s| s.as_u64()).unwrap_or(0),
                free: o.get("SizeRemaining").and_then(|s| s.as_u64()).unwrap_or(0),
            })
        })
        .collect()
}

/// Every drive with a letter.
pub fn list() -> Vec<Drive> {
    #[cfg(windows)]
    {
        let out = quiet(Command::new("powershell").args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Get-Volume | Where-Object DriveLetter | Select-Object @{n='DriveLetter';e={[string]$_.DriveLetter}},FileSystemLabel,FileSystem,@{n='DriveType';e={[string]$_.DriveType}},Size,SizeRemaining | ConvertTo-Json -Compress",
        ]))
        .output();
        let mut drives = out.map(|o| parse_volumes(&String::from_utf8_lossy(&o.stdout))).unwrap_or_default();
        drives.sort_by(|a, b| a.root.cmp(&b.root));
        drives
    }
    #[cfg(not(windows))]
    {
        // Developing on Linux: mounted file systems from df.
        let out = Command::new("df").args(["-B1", "--output=target,fstype,size,avail"]).output();
        out.map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .skip(1)
                .filter_map(|l| {
                    let f: Vec<&str> = l.split_whitespace().collect();
                    if f.len() < 4 {
                        return None;
                    }
                    Some(Drive {
                        root: PathBuf::from(f[0]),
                        label: String::new(),
                        filesystem: if f[1] == "vfat" { "FAT32".into() } else { f[1].into() },
                        removable: f[0].starts_with("/media") || f[0].starts_with("/run/media"),
                        size: f[2].parse().unwrap_or(0),
                        free: f[3].parse().unwrap_or(0),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
    }
}

/// The drive a path is on, and its free space.
pub fn free_space(path: &Path) -> Option<u64> {
    let drives = list();
    let full = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let s = full.to_string_lossy().replace("\\\\?\\", "").to_ascii_lowercase();
    drives
        .iter()
        .filter(|d| s.starts_with(&d.root.to_string_lossy().to_ascii_lowercase()))
        .max_by_key(|d| d.root.as_os_str().len())
        .map(|d| d.free)
}

/// What is already on a card: the homebrew environment and an earlier install.
pub struct CardState {
    pub aroma: bool,
    pub installed: Option<serde_json::Value>,
    pub has_pack: bool,
    pub saves: usize,
}

pub fn inspect_card(root: &Path) -> CardState {
    let mudcrab = root.join("wiiu").join("mudcrab");
    CardState {
        aroma: root.join("wiiu").join("environments").join("aroma").is_dir(),
        installed: std::fs::read_to_string(mudcrab.join("install.json")).ok().and_then(|s| serde_json::from_str(&s).ok()),
        has_pack: mudcrab.join("areas.txt").is_file(),
        saves: std::fs::read_dir(mudcrab.join("saves")).map(|d| d.count()).unwrap_or(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_powershell_volumes() {
        let one = r#"{"DriveLetter":"E","FileSystemLabel":"WIIU","FileSystem":"FAT32","DriveType":"Removable","Size":31902400512,"SizeRemaining":20000000000}"#;
        let d = parse_volumes(one);
        assert_eq!(d.len(), 1);
        assert!(d[0].removable && d[0].fat32());
        assert_eq!(d[0].root, PathBuf::from("E:\\"));
        let many = r#"[{"DriveLetter":"C","FileSystemLabel":"","FileSystem":"NTFS","DriveType":"Fixed","Size":500,"SizeRemaining":100},{"DriveLetter":"F","FileSystemLabel":"SD","FileSystem":"exFAT","DriveType":"Removable","Size":64,"SizeRemaining":60}]"#;
        let d = parse_volumes(many);
        assert_eq!(d.len(), 2);
        assert!(!d[0].removable);
        assert!(d[1].removable && !d[1].fat32());
    }
}
