//! The bug report: the logs, what was installed and a few facts about the PC, in one zip to send
//! to the developer. No game files and no saves go in it.

use crate::paths;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// The last `max` bytes of a file (logs can be long).
fn tail(path: &Path, max: u64) -> Option<Vec<u8>> {
    let mut f = fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    if len > max {
        f.seek(SeekFrom::Start(len - max)).ok()?;
    }
    let mut out = Vec::new();
    f.read_to_end(&mut out).ok()?;
    Some(out)
}

pub struct Facts {
    pub game_version: String,
    pub game_edition: String,
    pub card: Option<PathBuf>,
    pub work: PathBuf,
    pub options: String,
}

/// Writes the report to the Desktop (or the data folder) and returns where.
pub fn make(facts: &Facts) -> Result<PathBuf, String> {
    let desktop = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(|h| PathBuf::from(h).join("Desktop"));
    let dir = desktop.filter(|d| d.is_dir()).unwrap_or_else(paths::data_dir);
    let path = dir.join(format!("MudcrabWiiUPort-report-{}.zip", paths::stamp()));
    let file = fs::File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut zip = zip::ZipWriter::new(file);
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let mut add = |name: &str, bytes: &[u8]| -> Result<(), String> {
        zip.start_file(name, opts).map_err(|e| e.to_string())?;
        zip.write_all(bytes).map_err(|e| e.to_string())
    };
    let summary = format!(
        "{} {}\nwritten: {}\nwindows: {}\nprocessors: {}\ngame: {} ({})\noptions: {}\nwork folder: {}\nSD card: {}\n",
        paths::APP_NAME,
        paths::VERSION,
        paths::now_text(),
        std::env::var("OS").unwrap_or_else(|_| std::env::consts::OS.into()),
        std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0),
        facts.game_edition,
        facts.game_version,
        facts.options,
        facts.work.display(),
        facts.card.as_ref().map(|c| c.display().to_string()).unwrap_or_else(|| "none".into()),
    );
    add("summary.txt", summary.as_bytes())?;
    let logs = facts.work.join("logs");
    for name in ["installer.log", "convert.log", "pack.log", "convert-report.json"] {
        if let Some(b) = tail(&logs.join(name), 4_000_000) {
            add(name, &b)?;
        }
    }
    if let Some(card) = &facts.card {
        let m = card.join("wiiu").join("mudcrab");
        for name in ["startup-log.txt", "install.json", "areas.txt"] {
            if let Some(b) = tail(&m.join(name), 4_000_000) {
                add(&format!("sd-card/{name}"), &b)?;
            }
        }
    }
    zip.finish().map_err(|e| e.to_string())?;
    Ok(path)
}

/// Shows a file in Explorer.
pub fn reveal(path: &Path) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("explorer").arg(format!("/select,{}", path.display())).spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("xdg-open").arg(path.parent().unwrap_or(path)).spawn();
    }
}
