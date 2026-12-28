//! Is there a newer installer? Asks GitHub for the project's latest release.

use crate::paths::VERSION;

/// "owner/repository" on GitHub, set when the installer is built (MUDCRAB_UPDATE_REPO).
pub const REPO: Option<&str> = option_env!("MUDCRAB_UPDATE_REPO");

pub struct Release {
    pub version: String,
    pub page: String,
    pub notes: String,
}

/// "v1.2.10" -> [1, 2, 10]
pub fn parse_version(v: &str) -> Vec<u32> {
    v.trim().trim_start_matches(['v', 'V']).split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).map(|s| s.parse().unwrap_or(0)).collect()
}

pub fn newer(candidate: &str, current: &str) -> bool {
    let (a, b) = (parse_version(candidate), parse_version(current));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x > y;
        }
    }
    false
}

/// The latest release when it is newer than this installer; None when it is not (or when there
/// is no repository set or no connection).
pub fn check() -> Result<Option<Release>, String> {
    let Some(repo) = REPO.filter(|r| !r.is_empty()) else { return Ok(None) };
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let body: serde_json::Value = ureq::get(&url)
        .header("User-Agent", "MudcrabWiiUPortSetup")
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| e.to_string())?
        .body_mut()
        .read_json()
        .map_err(|e| e.to_string())?;
    let tag = body.get("tag_name").and_then(|t| t.as_str()).unwrap_or("");
    if tag.is_empty() || !newer(tag, VERSION) {
        return Ok(None);
    }
    Ok(Some(Release {
        version: tag.trim_start_matches(['v', 'V']).to_string(),
        page: body.get("html_url").and_then(|t| t.as_str()).unwrap_or("").to_string(),
        notes: body.get("body").and_then(|t| t.as_str()).unwrap_or("").chars().take(600).collect(),
    }))
}

/// Opens a web page in the person's browser.
pub fn open(url: &str) {
    #[cfg(windows)]
    {
        let mut c = std::process::Command::new("explorer");
        let _ = c.arg(url).spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert!(newer("v1.0.1", "1.0.0"));
        assert!(newer("1.10.0", "1.9.9"));
        assert!(!newer("v1.0.0", "1.0.0"));
        assert!(!newer("0.9", "1.0.0"));
    }
}
