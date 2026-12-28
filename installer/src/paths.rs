//! Where the installer keeps things, its name and version, and the tools it carries.

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub const APP_NAME: &str = "Mudcrab Wii U Port";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The version as people see it: "1.0" for 1.0.0, "1.0.1" for a fix after it.
pub fn version_label() -> String {
    VERSION.strip_suffix(".0").filter(|v| v.contains('.')).unwrap_or(VERSION).to_string()
}

mod payload {
    include!(concat!(env!("OUT_DIR"), "/payload.rs"));
}

/// %LOCALAPPDATA%\MudcrabWiiUPort (or ~/.local/share/MudcrabWiiUPort elsewhere).
pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("share")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("MudcrabWiiUPort")
}

pub struct Tools {
    pub converter: PathBuf,
    pub packer: PathBuf,
    pub app: PathBuf,
}

fn exe_name(base: &str) -> String {
    if cfg!(windows) { format!("{base}.exe") } else { base.to_string() }
}

/// The tools, unpacked from the installer into the data folder (once per version), or found next
/// to the installer in a `payload` folder.
pub fn unpack_tools() -> Result<Tools, String> {
    let dir = data_dir().join("tools").join(VERSION);
    if !payload::FILES.is_empty() {
        fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for (name, bytes) in payload::FILES {
            let to = dir.join(name);
            // The same version can be built again (fixes before a release): what is there is
            // kept only if it is these exact bytes.
            let fresh = fs::metadata(&to).map(|m| m.len() == bytes.len() as u64).unwrap_or(false)
                && fs::read(&to).map(|b| b.as_slice() == *bytes).unwrap_or(false);
            if !fresh {
                fs::write(&to, bytes).map_err(|e| format!("{}: {e}", to.display()))?;
            }
        }
        return Ok(Tools { converter: dir.join("converter.exe"), packer: dir.join("wiiu-pack.exe"), app: dir.join("mudcrab_wiiu.wuhb") });
    }
    let here = std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.to_path_buf())).unwrap_or_default();
    let mut places = vec![here.join("payload"), here.clone()];
    if let Some(d) = std::env::var_os("MUDCRAB_TOOLS_DIR") {
        places.insert(0, PathBuf::from(d)); // for testing
    }
    for d in places {
        let t = Tools { converter: d.join(exe_name("converter")), packer: d.join(exe_name("wiiu-pack")), app: d.join("mudcrab_wiiu.wuhb") };
        if t.converter.is_file() && t.packer.is_file() && t.app.is_file() {
            return Ok(t);
        }
    }
    Err("The installer's tools are missing (converter, wiiu-pack and the Wii U app). Download the installer again.".into())
}

pub fn has_payload() -> bool {
    !payload::FILES.is_empty()
}

/// Days since 1970-01-01 to (year, month, day) (Howard Hinnant's civil-from-days).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn parts() -> (i64, u32, u32, u64, u64, u64) {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let (y, m, d) = civil((secs / 86_400) as i64);
    let t = secs % 86_400;
    (y, m, d, t / 3600, (t / 60) % 60, t % 60)
}

/// "2026-11-02 17:40 UTC"
pub fn now_text() -> String {
    let (y, m, d, h, mi, _) = parts();
    format!("{y}-{m:02}-{d:02} {h:02}:{mi:02} UTC")
}

/// "20261102-174012", for folder names.
pub fn stamp() -> String {
    let (y, m, d, h, mi, s) = parts();
    format!("{y}{m:02}{d:02}-{h:02}{mi:02}{s:02}")
}

#[cfg(test)]
mod tests {
    #[test]
    fn dates() {
        assert_eq!(super::civil(0), (1970, 1, 1));
        assert_eq!(super::civil(20_758), (2026, 11, 1));
    }
}
