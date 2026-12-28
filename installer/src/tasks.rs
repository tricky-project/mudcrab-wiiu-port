//! The build itself, on a thread of its own: unpack the tools, convert the game files, pack them
//! for the Wii U, back up the saves on the card, copy, check. Each step reports progress and log
//! lines to the window; any of them can be paused (the running tool is stopped) and picked up
//! again later, even after a restart.

use crate::paths;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Step {
    Tools,
    Convert,
    Pack,
    Backup,
    Copy,
    Verify,
}

pub const STEPS: [(Step, &str); 6] = [
    (Step::Tools, "Unpack the tools"),
    (Step::Convert, "Convert your game files"),
    (Step::Pack, "Build the Wii U files"),
    (Step::Backup, "Back up your saves"),
    (Step::Copy, "Copy to the SD card"),
    (Step::Verify, "Check the SD card"),
];

#[derive(Clone, Debug, PartialEq)]
pub enum StepState {
    Waiting,
    Running,
    Done,
    Skipped,
    Warning(String),
    Failed(String),
}

pub enum Msg {
    State(Step, StepState),
    /// Fraction 0..1 (None: no way to tell), a short line, the time left if known.
    Progress(Step, Option<f32>, String, Option<String>),
    Log(String),
    /// A step finished for good (remembered so a later run skips it).
    Completed(Step),
    Finished(Result<(), String>),
}

/// Texture quality: the size object textures are packed at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Quality {
    Low,
    Standard,
    High,
}

impl Quality {
    pub fn texture_size(self) -> u32 {
        match self {
            Quality::Low => 256,
            Quality::Standard => 512,
            Quality::High => 1024,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Quality::Low => "Low (quickest to load, least space)",
            Quality::Standard => "Standard (recommended)",
            Quality::High => "High (sharpest, slower to load)",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Options {
    pub quality: Quality,
    /// Only Whiterun, Riverwood and Helgen: a quick test install.
    pub quick: bool,
    pub solstheim: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options { quality: Quality::Standard, quick: false, solstheim: false }
    }
}

impl Options {
    /// What a pack made with these options looks like: a pack made with others is rebuilt.
    pub fn signature(&self) -> String {
        format!("{}/{}/{}", self.quality.texture_size(), self.quick, self.solstheim)
    }
    /// Roughly how much the SD card needs (bytes), from the developer's own full pack.
    pub fn sd_bytes(&self) -> u64 {
        let base: f64 = if self.quick { 2.5 } else if self.solstheim { 29.0 } else { 21.0 };
        let tex = match self.quality {
            Quality::Low => -0.2,
            Quality::Standard => 0.0,
            Quality::High => if self.quick { 0.3 } else { 1.2 },
        };
        ((base + tex) * 1e9) as u64
    }
    /// Roughly how much the PC needs where the build happens: the converted game files, the
    /// pack and the packer's caches.
    pub fn pc_bytes(&self) -> u64 {
        35_000_000_000 + self.sd_bytes() + 5_000_000_000
    }
}

#[derive(Clone, Debug)]
pub struct Job {
    pub game: PathBuf,
    pub game_version: String,
    /// The SD card's root (None: build only, copy later).
    pub card: Option<PathBuf>,
    pub work: PathBuf,
    pub options: Options,
    pub converted: bool,
    /// The pack in the work folder was started with these options (it is picked up, not redone).
    pub resume_pack: bool,
    pub packed: bool,
}

#[derive(Default)]
pub struct Control {
    pub pause: AtomicBool,
    pub child: Mutex<Option<Child>>,
}

impl Control {
    pub fn request_pause(&self) {
        self.pause.store(true, Ordering::SeqCst);
        if let Some(c) = self.child.lock().unwrap().as_mut() {
            let _ = c.kill();
        }
    }
    fn paused(&self) -> bool {
        self.pause.load(Ordering::SeqCst)
    }
}

pub const PAUSED: &str = "Paused";

struct Ctx<'a> {
    tx: &'a Sender<Msg>,
    ctrl: &'a Control,
    log: Mutex<Option<fs::File>>,
}

impl Ctx<'_> {
    fn log(&self, line: impl AsRef<str>) {
        let line = line.as_ref();
        if let Some(f) = self.log.lock().unwrap().as_mut() {
            let _ = writeln!(f, "{line}");
        }
        let _ = self.tx.send(Msg::Log(line.to_string()));
    }
    fn state(&self, step: Step, s: StepState) {
        let _ = self.tx.send(Msg::State(step, s));
    }
    fn progress(&self, step: Step, f: Option<f32>, text: impl Into<String>, left: Option<String>) {
        let _ = self.tx.send(Msg::Progress(step, f, text.into(), left));
    }
    fn check_pause(&self) -> Result<(), String> {
        if self.ctrl.paused() {
            Err(PAUSED.into())
        } else {
            Ok(())
        }
    }
}

pub fn run(job: Job, ctrl: Arc<Control>, tx: Sender<Msg>) {
    let _ = fs::create_dir_all(job.work.join("logs"));
    let log = fs::OpenOptions::new().create(true).append(true).open(job.work.join("logs").join("installer.log")).ok();
    let ctx = Ctx { tx: &tx, ctrl: &ctrl, log: Mutex::new(log) };
    ctx.log(format!("=== {} {} - {}", paths::APP_NAME, paths::VERSION, paths::now_text()));
    let result = steps(&job, &ctx);
    match &result {
        Ok(()) => ctx.log("All done."),
        Err(e) if e == PAUSED => ctx.log("Paused. Press Resume (now or after restarting the installer) to carry on."),
        Err(e) => ctx.log(format!("Stopped: {e}")),
    }
    let _ = tx.send(Msg::Finished(result));
}

fn steps(job: &Job, ctx: &Ctx) -> Result<(), String> {
    // 1. The tools, from inside the installer.
    ctx.state(Step::Tools, StepState::Running);
    let tools = paths::unpack_tools().map_err(|e| fail(ctx, Step::Tools, e))?;
    ctx.state(Step::Tools, StepState::Done);

    // 2. The game files, converted (skipped when an earlier run finished it).
    let converted = job.work.join("converted");
    let have_db = converted.join("skyrim_world.db").is_file() && converted.join("cell_cache.rkyv").is_file();
    if job.converted && have_db {
        ctx.state(Step::Convert, StepState::Skipped);
        ctx.log("The game files were converted on an earlier run: kept.");
    } else {
        ctx.state(Step::Convert, StepState::Running);
        ctx.check_pause()?;
        let mut cmd = Command::new(&tools.converter);
        cmd.arg(&job.game).arg(&converted).arg("--report-json").arg(job.work.join("logs").join("convert-report.json"));
        let code = run_tool(ctx, Step::Convert, cmd, &job.work.join("logs").join("convert.log"))?;
        let have_db = converted.join("skyrim_world.db").is_file() && converted.join("cell_cache.rkyv").is_file();
        match (code, have_db) {
            (0, true) => ctx.state(Step::Convert, StepState::Done),
            // The converter says "incomplete" when some files could not be read but the rest is fine.
            (1, true) => ctx.state(Step::Convert, StepState::Warning("Some game files could not be converted; the rest is fine.".into())),
            _ => return Err(fail(ctx, Step::Convert, format!("The converter stopped (code {code}). See convert.log in the log folder."))),
        }
        let _ = ctx.tx.send(Msg::Completed(Step::Convert));
    }

    // 3. The Wii U files.
    let pack_dir = job.work.join("pack");
    if job.packed && pack_dir.join("areas.txt").is_file() {
        ctx.state(Step::Pack, StepState::Skipped);
        ctx.log("The Wii U files were built on an earlier run with the same options: kept.");
    } else {
        ctx.state(Step::Pack, StepState::Running);
        ctx.check_pause()?;
        if !job.resume_pack {
            // Built with other options before: those areas go, the music and voices stay.
            for d in ["areas"] {
                let _ = fs::remove_dir_all(pack_dir.join(d));
            }
            if let Ok(entries) = fs::read_dir(&pack_dir) {
                for e in entries.flatten() {
                    let n = e.file_name().to_string_lossy().to_string();
                    if n.ends_with(".pak") || n == "texstore.bin" || n == "packed.txt" || n == "areas.txt" {
                        let _ = fs::remove_file(e.path());
                    }
                }
            }
        }
        let _ = fs::create_dir_all(&pack_dir);
        let mut cmd = Command::new(&tools.packer);
        cmd.arg(&converted)
            .arg(&pack_dir)
            .arg("--skyrim-data")
            .arg(&job.game)
            .arg("--object-texture-size")
            .arg(job.options.quality.texture_size().to_string());
        if job.options.quick {
            cmd.arg("--small");
        }
        if !job.options.solstheim {
            cmd.arg("--no-solstheim");
        }
        if job.resume_pack {
            cmd.arg("--resume");
        }
        let code = run_tool(ctx, Step::Pack, cmd, &job.work.join("logs").join("pack.log"))?;
        if code != 0 || !pack_dir.join("areas.txt").is_file() {
            return Err(fail(ctx, Step::Pack, format!("The packer stopped (code {code}). See pack.log in the log folder.")));
        }
        ctx.state(Step::Pack, StepState::Done);
        let _ = ctx.tx.send(Msg::Completed(Step::Pack));
    }

    let Some(card) = &job.card else {
        for s in [Step::Backup, Step::Copy, Step::Verify] {
            ctx.state(s, StepState::Skipped);
        }
        ctx.log(format!("Built in {}. Choose an SD card to copy it there.", pack_dir.display()));
        return Ok(());
    };
    if !card.exists() {
        return Err(fail(ctx, Step::Backup, format!("The SD card ({}) is not there any more: put it back in and press Resume.", card.display())));
    }
    let target = card.join("wiiu").join("mudcrab");

    // 4. Saves, copied to the PC before anything on the card changes.
    ctx.state(Step::Backup, StepState::Running);
    match backup_saves(&target) {
        Ok(Some((dir, n))) => {
            ctx.log(format!("Backed up {n} save files to {}", dir.display()));
            ctx.state(Step::Backup, StepState::Done);
        }
        Ok(None) => ctx.state(Step::Backup, StepState::Skipped),
        Err(e) => return Err(fail(ctx, Step::Backup, e)),
    }

    // 5. Copy (only what changed), the app itself, and a note of what was installed.
    ctx.state(Step::Copy, StepState::Running);
    sync(ctx, &pack_dir, &target)?;
    let apps = card.join("wiiu").join("apps");
    fs::create_dir_all(&apps).map_err(|e| fail(ctx, Step::Copy, format!("{}: {e}", apps.display())))?;
    fs::copy(&tools.app, apps.join("mudcrab_wiiu.wuhb")).map_err(|e| fail(ctx, Step::Copy, format!("Copying the app: {e}")))?;
    let note = serde_json::json!({
        "app": paths::APP_NAME,
        "installer": paths::VERSION,
        "installed": paths::now_text(),
        "game_version": job.game_version,
        "options": job.options,
    });
    let _ = fs::write(target.join("install.json"), serde_json::to_string_pretty(&note).unwrap_or_default());
    ctx.state(Step::Copy, StepState::Done);

    // 6. Every file there, the right size (any that are not, copied again).
    ctx.state(Step::Verify, StepState::Running);
    let bad = verify(ctx, &pack_dir, &target)?;
    if bad.is_empty() {
        ctx.state(Step::Verify, StepState::Done);
    } else {
        ctx.log(format!("{} files were wrong on the card; copying them again", bad.len()));
        for rel in &bad {
            copy_file(&pack_dir.join(rel), &target.join(rel)).map_err(|e| fail(ctx, Step::Verify, e))?;
        }
        let again = verify(ctx, &pack_dir, &target)?;
        if again.is_empty() {
            ctx.state(Step::Verify, StepState::Done);
        } else {
            return Err(fail(ctx, Step::Verify, format!("{} files could not be written correctly. The card may be failing or full.", again.len())));
        }
    }
    Ok(())
}

fn fail(ctx: &Ctx, step: Step, e: impl Into<String>) -> String {
    let e = e.into();
    if e == PAUSED {
        ctx.state(step, StepState::Waiting);
    } else {
        ctx.state(step, StepState::Failed(e.clone()));
    }
    e
}

/// Progress in a tool's output: the converter's "[overall 42%]" and "~01:02:03 left", the
/// packer's "[12/1450]".
pub fn parse_progress(line: &str) -> (Option<f32>, Option<String>) {
    let mut fraction = None;
    if let Some(i) = line.find("[overall") {
        let rest = &line[i + 8..];
        if let Some(p) = rest.find('%') {
            fraction = rest[..p].trim().parse::<f32>().ok().map(|v| v / 100.0);
        }
    } else if let (Some(a), Some(b)) = (line.find('['), line.find(']')) {
        if b > a {
            if let Some((n, t)) = line[a + 1..b].split_once('/') {
                if let (Ok(n), Ok(t)) = (n.trim().parse::<f32>(), t.trim().parse::<f32>()) {
                    if t > 0.0 {
                        fraction = Some(((n - 1.0).max(0.0) / t).clamp(0.0, 1.0));
                    }
                }
            }
        }
    }
    let left = line.find('~').and_then(|i| {
        let rest = &line[i + 1..];
        rest.find(" left").map(|e| rest[..e].trim().to_string())
    });
    (fraction, left)
}

fn hms(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
}

/// Runs a tool, its output to a log file and the window, until it ends or is paused.
fn run_tool(ctx: &Ctx, step: Step, mut cmd: Command, log_path: &Path) -> Result<i32, String> {
    crate::drives::quiet(&mut cmd);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).stdin(Stdio::null());
    ctx.log(format!("> {:?}", cmd));
    let mut child = cmd.spawn().map_err(|e| fail(ctx, step, format!("Could not start {:?}: {e}", cmd.get_program())))?;
    let out = child.stdout.take();
    let err = child.stderr.take();
    *ctx.ctrl.child.lock().unwrap() = Some(child);
    let mut log = fs::OpenOptions::new().create(true).append(true).open(log_path).ok();
    let (ltx, lrx) = std::sync::mpsc::channel::<String>();
    let mut readers = Vec::new();
    for stream in [out.map(|s| Box::new(s) as Box<dyn Read + Send>), err.map(|s| Box::new(s) as Box<dyn Read + Send>)].into_iter().flatten() {
        let ltx = ltx.clone();
        readers.push(std::thread::spawn(move || {
            // Lines end with \n, or \r when a tool redraws one line on a terminal.
            let mut r = BufReader::new(stream);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                let mut byte = [0u8; 1];
                let mut any = false;
                loop {
                    match r.read(&mut byte) {
                        Ok(0) => break,
                        Ok(_) => {
                            any = true;
                            if byte[0] == b'\n' || byte[0] == b'\r' {
                                break;
                            }
                            buf.push(byte[0]);
                        }
                        Err(_) => break,
                    }
                }
                if !any {
                    break;
                }
                let line = String::from_utf8_lossy(&buf).trim_end().to_string();
                if !line.is_empty() && ltx.send(line).is_err() {
                    break;
                }
            }
            let _ = r.fill_buf();
        }));
    }
    drop(ltx);
    let start = Instant::now();
    let mut last_fraction = None;
    for line in lrx {
        if let Some(f) = log.as_mut() {
            let _ = writeln!(f, "{line}");
        }
        let (fraction, left) = parse_progress(&line);
        if fraction.is_some() {
            last_fraction = fraction;
        }
        // The packer gives no time left: from how far it has come.
        let left = left.or_else(|| {
            let f = fraction?;
            (f > 0.01).then(|| hms(start.elapsed().as_secs_f64() * (1.0 - f as f64) / f as f64))
        });
        ctx.progress(step, last_fraction, line.clone(), left);
        if line.starts_with("warning") || line.starts_with("note") || fraction.is_none() {
            let _ = ctx.tx.send(Msg::Log(line));
        }
    }
    for r in readers {
        let _ = r.join();
    }
    let status = ctx.ctrl.child.lock().unwrap().take().map(|mut c| c.wait());
    if ctx.ctrl.paused() {
        return Err(fail(ctx, step, PAUSED));
    }
    match status {
        Some(Ok(s)) => Ok(s.code().unwrap_or(-1)),
        Some(Err(e)) => Err(fail(ctx, step, e.to_string())),
        None => Err(fail(ctx, step, "The tool disappeared")),
    }
}

/// Files the game itself writes on the card: never deleted or overwritten by an install.
pub const KEEP: [&str; 5] = ["saves", "save.txt", "settings.txt", "startup-log.txt", "install.json"];

fn kept(rel: &Path) -> bool {
    rel.components().next().map(|c| KEEP.iter().any(|k| c.as_os_str().eq_ignore_ascii_case(k))).unwrap_or(false)
}

/// Whether a file of the pack goes on the card (not the packer's own working files and notes).
fn wanted_on_card(rel: &Path) -> bool {
    !kept(rel)
        && !rel.components().any(|c| c.as_os_str() == ".work")
        && rel.extension().is_none_or(|e| e != "partial" && e != "tmp")
        && rel != Path::new("packed.txt")
}

/// Every file under `root`, relative to it, with its size.
pub fn walk(root: &Path) -> Vec<(PathBuf, u64)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let p = e.path();
            let Ok(meta) = e.metadata() else { continue };
            if meta.is_dir() {
                stack.push(p);
            } else if let Ok(rel) = p.strip_prefix(root) {
                out.push((rel.to_path_buf(), meta.len()));
            }
        }
    }
    out.sort();
    out
}

/// The saves (and the game's settings) copied to the PC. None when there is nothing to keep.
pub fn backup_saves(target: &Path) -> Result<Option<(PathBuf, usize)>, String> {
    let files: Vec<(PathBuf, u64)> = walk(target).into_iter().filter(|(rel, _)| kept(rel)).collect();
    if files.is_empty() {
        return Ok(None);
    }
    let dir = paths::data_dir().join("save-backups").join(paths::stamp());
    for (rel, _) in &files {
        let to = dir.join(rel);
        if let Some(p) = to.parent() {
            fs::create_dir_all(p).map_err(|e| format!("{}: {e}", p.display()))?;
        }
        fs::copy(target.join(rel), &to).map_err(|e| format!("Backing up {}: {e}", rel.display()))?;
    }
    Ok(Some((dir, files.len())))
}

/// Puts a backup's saves back on a card (the newer one wins where both have a file).
pub fn restore_saves(backup: &Path, target: &Path) -> Result<usize, String> {
    let mut n = 0;
    for (rel, _) in walk(backup) {
        let to = target.join(&rel);
        if let Some(p) = to.parent() {
            fs::create_dir_all(p).map_err(|e| format!("{}: {e}", p.display()))?;
        }
        fs::copy(backup.join(&rel), &to).map_err(|e| format!("{}: {e}", rel.display()))?;
        n += 1;
    }
    Ok(n)
}

fn copy_file(from: &Path, to: &Path) -> Result<(), String> {
    if let Some(p) = to.parent() {
        fs::create_dir_all(p).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    let tmp = to.with_extension("partial");
    fs::copy(from, &tmp).map_err(|e| format!("Copying {}: {e}", from.display()))?;
    fs::rename(&tmp, to).map_err(|e| format!("Copying {}: {e}", to.display()))?;
    Ok(())
}

fn modified(p: &Path) -> Option<SystemTime> {
    fs::metadata(p).ok()?.modified().ok()
}

/// Makes the card's folder match the pack: copies what is new or changed, removes what the pack
/// no longer has, and leaves the game's own files (saves, settings) alone.
fn sync(ctx: &Ctx, from: &Path, to: &Path) -> Result<(), String> {
    let files: Vec<(PathBuf, u64)> = walk(from).into_iter().filter(|(rel, _)| wanted_on_card(rel)).collect();
    let total: u64 = files.iter().map(|f| f.1).sum::<u64>().max(1);
    let mut done = 0u64;
    let start = Instant::now();
    let mut copied = 0u64;
    let mut last = Instant::now();
    for (rel, size) in &files {
        ctx.check_pause().map_err(|e| fail(ctx, Step::Copy, e))?;
        let src = from.join(rel);
        let dst = to.join(rel);
        let same = fs::metadata(&dst).map(|m| m.len() == *size).unwrap_or(false)
            && matches!((modified(&src), modified(&dst)), (Some(a), Some(b)) if b >= a);
        if !same {
            copy_file(&src, &dst).map_err(|e| fail(ctx, Step::Copy, e))?;
            copied += size;
        }
        done += size;
        if last.elapsed().as_millis() > 250 {
            last = Instant::now();
            let f = done as f32 / total as f32;
            let rate = copied as f64 / start.elapsed().as_secs_f64().max(0.1);
            let left = if rate > 1.0 { Some(hms((total - done) as f64 / rate.max(1.0))) } else { None };
            ctx.progress(Step::Copy, Some(f), format!("{} of {} ({:.1} MB/s)", crate::drives::gb(done), crate::drives::gb(total), rate / 1e6), left);
        }
    }
    // What an older install had that this one does not.
    let wanted: HashSet<PathBuf> = files.iter().map(|f| f.0.clone()).collect();
    let mut removed = 0;
    for (rel, _) in walk(to) {
        if !kept(&rel) && !wanted.contains(&rel) && fs::remove_file(to.join(&rel)).is_ok() {
            removed += 1;
        }
    }
    remove_empty_dirs(to);
    ctx.log(format!("Copied {} ({} files unchanged were skipped); removed {removed} old files", crate::drives::gb(copied), files.len()));
    Ok(())
}

fn remove_empty_dirs(dir: &Path) {
    if let Ok(entries) = fs::read_dir(dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                remove_empty_dirs(&p);
                let _ = fs::remove_dir(&p); // fails (and stays) unless empty
            }
        }
    }
}

/// Files on the card that are missing or the wrong size.
fn verify(ctx: &Ctx, from: &Path, to: &Path) -> Result<Vec<PathBuf>, String> {
    let files: Vec<(PathBuf, u64)> = walk(from).into_iter().filter(|(rel, _)| wanted_on_card(rel)).collect();
    let n = files.len().max(1);
    let mut bad = Vec::new();
    for (i, (rel, size)) in files.iter().enumerate() {
        if i % 64 == 0 {
            ctx.check_pause().map_err(|e| fail(ctx, Step::Verify, e))?;
            ctx.progress(Step::Verify, Some(i as f32 / n as f32), format!("{i} of {n} files"), None);
        }
        if fs::metadata(to.join(rel)).map(|m| m.len() != *size).unwrap_or(true) {
            bad.push(rel.clone());
        }
    }
    Ok(bad)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_both_tools_progress() {
        let (f, left) = parse_progress("Textures     42%  [overall  37%]  120 items/s  0:10:00 elapsed  ~1:02:03 left");
        assert_eq!(f, Some(0.37));
        assert_eq!(left.as_deref(), Some("1:02:03"));
        let (f, left) = parse_progress("[11/100]");
        assert_eq!(f, Some(0.1));
        assert_eq!(left, None);
        assert_eq!(parse_progress("== Helgen ==").0, None);
    }

    #[test]
    fn copies_what_changed_and_keeps_the_saves() {
        let base = std::env::temp_dir().join("mudcrab-installer-sync-test");
        let _ = fs::remove_dir_all(&base);
        let (src, dst) = (base.join("pack"), base.join("card"));
        fs::create_dir_all(src.join("areas").join("helgen")).unwrap();
        fs::write(src.join("areas.txt"), "new").unwrap();
        fs::write(src.join("areas").join("helgen").join("terrain.bin"), "land").unwrap();
        fs::create_dir_all(dst.join("saves")).unwrap();
        fs::create_dir_all(dst.join("areas").join("plains")).unwrap();
        fs::write(dst.join("saves").join("save0001.txt"), "mine").unwrap();
        fs::write(dst.join("areas").join("plains").join("terrain.bin"), "old").unwrap();
        fs::write(dst.join("settings.txt"), "volume 5").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let ctrl = Control::default();
        let ctx = Ctx { tx: &tx, ctrl: &ctrl, log: Mutex::new(None) };
        sync(&ctx, &src, &dst).unwrap();
        drop(rx);
        assert_eq!(fs::read_to_string(dst.join("areas.txt")).unwrap(), "new");
        assert!(dst.join("areas").join("helgen").join("terrain.bin").is_file());
        assert!(!dst.join("areas").join("plains").exists(), "old areas go");
        assert_eq!(fs::read_to_string(dst.join("saves").join("save0001.txt")).unwrap(), "mine");
        assert!(dst.join("settings.txt").is_file());
        assert!(verify(&ctx, &src, &dst).unwrap().is_empty());
    }
}

#[cfg(all(test, unix))]
mod run_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn script(path: &Path, body: &str) {
        fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// The whole build with stand-in tools: convert, pack, back up, copy, check.
    #[test]
    fn a_whole_install_with_stand_in_tools() {
        let base = std::env::temp_dir().join("mudcrab-installer-run-test");
        let _ = fs::remove_dir_all(&base);
        let tools = base.join("tools");
        fs::create_dir_all(&tools).unwrap();
        script(&tools.join("converter"), r#"mkdir -p "$2"; echo "Records  50%  [overall  50%]  ~0:01:00 left" >&2; touch "$2/skyrim_world.db" "$2/cell_cache.rkyv"; exit 1"#);
        script(
            &tools.join("wiiu-pack"),
            r#"echo "$@" > "$2/args.txt"; for i in 1 2 3; do echo "[$i/3]"; mkdir -p "$2/areas/a$i"; echo land > "$2/areas/a$i/terrain.bin"; done; mkdir -p "$2/voice/.work"; echo x > "$2/voice/.work/tmp"; echo list > "$2/areas.txt"; echo "0|" > "$2/packed.txt""#,
        );
        fs::write(tools.join("mudcrab_wiiu.wuhb"), "app").unwrap();
        std::env::set_var("MUDCRAB_TOOLS_DIR", &tools);
        std::env::set_var("LOCALAPPDATA", base.join("appdata"));
        let card = base.join("card");
        let saves = card.join("wiiu").join("mudcrab").join("saves");
        fs::create_dir_all(&saves).unwrap();
        fs::write(saves.join("save0001.txt"), "mine").unwrap();
        fs::write(card.join("wiiu").join("mudcrab").join("terrain.bin"), "old flat pack").unwrap();
        let job = Job {
            game: base.join("game"),
            game_version: "1.6.1170.0".into(),
            card: Some(card.clone()),
            work: base.join("work"),
            options: Options::default(),
            converted: false,
            resume_pack: false,
            packed: false,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        run(job, Arc::new(Control::default()), tx);
        let msgs: Vec<Msg> = rx.try_iter().collect();
        let finished = msgs.iter().find_map(|m| if let Msg::Finished(r) = m { Some(r.clone()) } else { None });
        assert_eq!(finished, Some(Ok(())));
        assert!(msgs.iter().any(|m| matches!(m, Msg::State(Step::Convert, StepState::Warning(_)))));
        let target = card.join("wiiu").join("mudcrab");
        assert!(target.join("areas").join("a3").join("terrain.bin").is_file());
        assert!(!target.join("voice").join(".work").exists(), "the packer's working files stay behind");
        assert!(!target.join("packed.txt").exists());
        assert!(!target.join("terrain.bin").exists(), "the old flat pack's files go");
        assert_eq!(fs::read_to_string(saves.join("save0001.txt")).unwrap(), "mine");
        assert!(card.join("wiiu").join("apps").join("mudcrab_wiiu.wuhb").is_file());
        assert!(target.join("install.json").is_file());
        let args = fs::read_to_string(base.join("work").join("pack").join("args.txt")).unwrap();
        assert!(args.contains("--no-solstheim") && args.contains("--object-texture-size 512") && !args.contains("--resume"));
        let backups = base.join("appdata").join("MudcrabWiiUPort").join("save-backups");
        assert_eq!(fs::read_dir(backups).unwrap().count(), 1);
    }
}
