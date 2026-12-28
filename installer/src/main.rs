//! Mudcrab Wii U Port setup: builds the Wii U port from the person's own copy of the game and
//! puts it on their SD card. Nothing from the game is in the installer.

#![cfg_attr(windows, windows_subsystem = "windows")]

mod drives;
mod game;
mod paths;
mod report;
mod tasks;
mod update;

use eframe::egui::{self, Color32, RichText};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use tasks::{Msg, Options, Quality, Step, StepState, STEPS};

fn heading(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(26.0).color(Color32::from_rgb(235, 230, 220)));
    ui.add_space(4.0);
}

const GOOD: Color32 = Color32::from_rgb(120, 200, 120);
const WARN: Color32 = Color32::from_rgb(230, 180, 90);
const BAD: Color32 = Color32::from_rgb(230, 120, 100);

/// What the installer remembers between runs.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Saved {
    game: String,
    card: String,
    work: String,
    options: Options,
    converted: bool,
    /// The options the pack in the work folder was (or is being) built with.
    pack_signature: String,
    packed: bool,
    /// A build was paused or cut short: offered to be picked up on the next start.
    unfinished: bool,
}

fn saved_path() -> PathBuf {
    paths::data_dir().join("installer.json")
}

impl Saved {
    fn load() -> Saved {
        std::fs::read_to_string(saved_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }
    fn store(&self) {
        let _ = std::fs::create_dir_all(paths::data_dir());
        let _ = std::fs::write(saved_path(), serde_json::to_string_pretty(self).unwrap_or_default());
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Welcome,
    Game,
    Card,
    Options,
    Build,
}

const PAGES: [(Page, &str); 5] = [
    (Page::Welcome, "Welcome"),
    (Page::Game, "Game files"),
    (Page::Card, "SD card"),
    (Page::Options, "Options"),
    (Page::Build, "Install"),
];

type UpdateResult = Arc<Mutex<Option<Result<Option<update::Release>, String>>>>;

struct App {
    page: Page,
    saved: Saved,
    found_games: Vec<PathBuf>,
    game_text: String,
    game: Option<game::GameInfo>,
    drives: Vec<drives::Drive>,
    card: Option<drives::Drive>,
    card_state: Option<drives::CardState>,
    build_only: bool,
    show_all_drives: bool,
    work_text: String,
    pc_free: Option<u64>,
    update: UpdateResult,
    // The build.
    rx: Option<Receiver<Msg>>,
    ctrl: Option<Arc<tasks::Control>>,
    states: HashMap<Step, StepState>,
    progress: HashMap<Step, (Option<f32>, String, Option<String>)>,
    log: VecDeque<String>,
    finished: Option<Result<(), String>>,
    message: Option<String>,
    backups: Vec<PathBuf>,
    backup_pick: usize,
}

impl App {
    fn new() -> App {
        let saved = Saved::load();
        let update: UpdateResult = Arc::new(Mutex::new(None));
        {
            let u = update.clone();
            std::thread::spawn(move || {
                let r = update::check();
                *u.lock().unwrap() = Some(r);
            });
        }
        let found_games = game::detect();
        let game_text = if !saved.game.is_empty() {
            saved.game.clone()
        } else {
            found_games.first().map(|p| p.display().to_string()).unwrap_or_default()
        };
        let work_text = if saved.work.is_empty() { paths::data_dir().join("build").display().to_string() } else { saved.work.clone() };
        let mut app = App {
            page: Page::Welcome,
            saved,
            found_games,
            game_text,
            game: None,
            drives: Vec::new(),
            card: None,
            card_state: None,
            build_only: false,
            show_all_drives: false,
            work_text,
            pc_free: None,
            update,
            rx: None,
            ctrl: None,
            states: HashMap::new(),
            progress: HashMap::new(),
            log: VecDeque::new(),
            finished: None,
            message: None,
            backups: Vec::new(),
            backup_pick: 0,
        };
        app.check_game();
        app.refresh_drives();
        // For screenshots while developing: open on a given page.
        match std::env::var("MUDCRAB_START_PAGE").as_deref() {
            Ok("game") => app.page = Page::Game,
            Ok("card") => app.page = Page::Card,
            Ok("options") => app.page = Page::Options,
            Ok("build") => app.page = Page::Build,
            _ => {}
        }
        app.refresh_backups();
        app
    }

    fn check_game(&mut self) {
        let path = PathBuf::from(self.game_text.trim());
        self.game = game::data_dir_of(&path).map(|d| game::inspect(&d)).or_else(|| {
            (!self.game_text.trim().is_empty()).then(|| game::GameInfo {
                data: path.clone(),
                problems: vec!["No game files there: choose the folder the game is installed in (it holds a Data folder).".into()],
                ..Default::default()
            })
        });
    }

    fn refresh_drives(&mut self) {
        self.drives = drives::list();
        let want = self.card.as_ref().map(|c| c.root.clone()).or_else(|| (!self.saved.card.is_empty()).then(|| PathBuf::from(&self.saved.card)));
        self.card = want.and_then(|w| self.drives.iter().find(|d| d.root == w).cloned());
        if self.card.is_none() {
            // The only removable FAT32 drive is almost certainly the card.
            let candidates: Vec<&drives::Drive> = self.drives.iter().filter(|d| d.removable && d.fat32()).collect();
            if candidates.len() == 1 {
                self.card = Some(candidates[0].clone());
            }
        }
        self.card_state = self.card.as_ref().map(|c| drives::inspect_card(&c.root));
        self.pc_free = drives::free_space(Path::new(&self.work_text)).or_else(|| drives::free_space(&paths::data_dir()));
    }

    fn refresh_backups(&mut self) {
        let dir = paths::data_dir().join("save-backups");
        self.backups = std::fs::read_dir(dir).map(|d| d.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect()).unwrap_or_default();
        self.backups.sort();
        self.backups.reverse();
        self.backup_pick = 0;
    }

    fn running(&self) -> bool {
        self.rx.is_some()
    }

    fn start(&mut self) {
        let Some(g) = self.game.clone() else { return };
        let work = PathBuf::from(self.work_text.trim());
        // Converted files are only reused when they came from the same game folder.
        if self.saved.game != g.data.display().to_string() || self.saved.work != work.display().to_string() {
            self.saved.converted = false;
            self.saved.packed = false;
            self.saved.pack_signature.clear();
        }
        let sig = self.saved.options.signature();
        let resume_pack = self.saved.pack_signature == sig && !self.saved.packed;
        let packed = self.saved.pack_signature == sig && self.saved.packed;
        if self.saved.pack_signature != sig {
            self.saved.packed = false;
        }
        self.saved.game = g.data.display().to_string();
        self.saved.work = work.display().to_string();
        self.saved.card = self.card.as_ref().map(|c| c.root.display().to_string()).unwrap_or_default();
        self.saved.pack_signature = sig;
        self.saved.unfinished = true;
        let job = tasks::Job {
            game: g.data.clone(),
            game_version: g.version_text(),
            card: if self.build_only { None } else { self.card.as_ref().map(|c| c.root.clone()) },
            work,
            options: self.saved.options.clone(),
            converted: self.saved.converted,
            resume_pack,
            packed,
        };
        self.saved.store();
        let (tx, rx) = std::sync::mpsc::channel();
        let ctrl = Arc::new(tasks::Control::default());
        let c = ctrl.clone();
        std::thread::spawn(move || tasks::run(job, c, tx));
        self.rx = Some(rx);
        self.ctrl = Some(ctrl);
        self.states = STEPS.iter().map(|(s, _)| (*s, StepState::Waiting)).collect();
        self.progress.clear();
        self.finished = None;
        self.message = None;
        self.page = Page::Build;
    }

    fn pump(&mut self) {
        let Some(rx) = &self.rx else { return };
        let mut done = None;
        while let Ok(m) = rx.try_recv() {
            match m {
                Msg::State(s, st) => {
                    self.states.insert(s, st);
                }
                Msg::Progress(s, f, text, left) => {
                    self.progress.insert(s, (f, text, left));
                }
                Msg::Log(l) => {
                    self.log.push_back(l);
                    while self.log.len() > 400 {
                        self.log.pop_front();
                    }
                }
                Msg::Completed(s) => {
                    match s {
                        Step::Convert => self.saved.converted = true,
                        Step::Pack => self.saved.packed = true,
                        _ => {}
                    }
                    self.saved.store();
                }
                Msg::Finished(r) => done = Some(r),
            }
        }
        if let Some(r) = done {
            self.saved.unfinished = r.is_err();
            self.saved.store();
            self.rx = None;
            self.ctrl = None;
            self.finished = Some(r);
            self.refresh_drives();
            self.refresh_backups();
        }
    }

    fn report_facts(&self) -> report::Facts {
        report::Facts {
            game_version: self.game.as_ref().map(|g| g.version_text()).unwrap_or_default(),
            game_edition: self.game.as_ref().map(|g| g.edition.clone()).unwrap_or_default(),
            card: self.card.as_ref().map(|c| c.root.clone()),
            work: PathBuf::from(self.work_text.trim()),
            options: self.saved.options.signature(),
        }
    }

    fn can_leave(&self, page: Page) -> bool {
        match page {
            Page::Welcome => true,
            Page::Game => self.game.as_ref().is_some_and(|g| g.usable()),
            Page::Card => self.build_only || self.card.as_ref().is_some_and(|c| c.fat32()),
            Page::Options => !self.work_text.trim().is_empty(),
            Page::Build => false,
        }
    }

    // ---------------------------------------------------------------------------------------
    // Pages

    fn welcome(&mut self, ui: &mut egui::Ui) {
        ui.heading(RichText::new(paths::APP_NAME).size(30.0));
        ui.label(RichText::new(format!("Version {} installer", paths::version_label())).weak());
        ui.add_space(12.0);
        ui.label(
            "This builds the Wii U port on your PC from your own copy of the game and copies it to your SD card. \
             Nothing from the game comes with this installer: everything is made here, from the game files you own.",
        );
        ui.add_space(8.0);
        ui.label(RichText::new("You will need").strong());
        ui.label("•  Your own installed copy of the game (Special or Anniversary Edition, PC).");
        ui.label("•  A Wii U running the Aroma homebrew environment.");
        ui.label("•  A FAT32 SD card: 32 GB for the whole world, or 8 GB for the quick test.");
        ui.label("•  About 70 GB free on this PC while it builds, and a few hours (it can be paused).");
        ui.add_space(12.0);
        if self.saved.unfinished {
            ui.group(|ui| {
                ui.label(RichText::new("An earlier install did not finish.").strong());
                ui.label("Everything it had done is kept: go through the steps again and press Install to carry on.");
            });
        }
        if !paths::has_payload() && paths::unpack_tools().is_err() {
            ui.add_space(8.0);
            ui.label(RichText::new("This copy of the installer is missing its tools. Download it again.").color(BAD));
        }
        ui.add_space(12.0);
        ui.label(
            RichText::new(
                "Mudcrab Wii U Port is an independent fan project. It is not made, endorsed or supported by \
                 Bethesda Softworks, ZeniMax Media or Nintendo. You need a legitimately bought copy of the game.",
            )
            .small()
            .weak(),
        );
    }

    fn game_page(&mut self, ui: &mut egui::Ui) {
        heading(ui, "Your game files");
        ui.label(format!("Choose where {} is installed on this PC.", game::GAME_NAME));
        ui.add_space(8.0);
        if !self.found_games.is_empty() {
            ui.label("Found on this PC:");
            for p in self.found_games.clone() {
                let chosen = self.game.as_ref().is_some_and(|g| g.data == p);
                if ui.radio(chosen, p.display().to_string()).clicked() {
                    self.game_text = p.display().to_string();
                    self.check_game();
                }
            }
            ui.add_space(6.0);
        } else {
            ui.label(RichText::new("No installed copy was found automatically. Choose its folder below.").color(WARN));
        }
        ui.horizontal(|ui| {
            ui.label("Folder:");
            let r = ui.add(egui::TextEdit::singleline(&mut self.game_text).desired_width(420.0));
            if r.lost_focus() {
                self.check_game();
            }
            #[cfg(windows)]
            if ui.button("Browse…").clicked() {
                if let Some(p) = rfd::FileDialog::new().set_title("The game's folder").pick_folder() {
                    self.game_text = p.display().to_string();
                    self.check_game();
                }
            }
            if ui.button("Check").clicked() {
                self.check_game();
            }
        });
        ui.add_space(10.0);
        let Some(g) = &self.game else { return };
        egui::Grid::new("game").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
            ui.label("Data folder");
            ui.label(g.data.display().to_string());
            ui.end_row();
            ui.label("Version");
            ui.label(format!("{} - {}", g.version_text(), g.edition));
            ui.end_row();
            for (file, label, present) in &g.masters {
                ui.label(*label);
                if *present {
                    ui.label(RichText::new(format!("Found  ({file})")).color(GOOD));
                } else {
                    ui.label(RichText::new(format!("Missing  ({file})")).color(BAD));
                }
                ui.end_row();
            }
            ui.label("Voices");
            ui.label(if g.voices { "Found" } else { "Not found" });
            ui.end_row();
            if g.creations > 0 {
                ui.label("Extra content");
                ui.label(format!("{} Creation files (not used by the port yet)", g.creations));
                ui.end_row();
            }
        });
        ui.add_space(6.0);
        for p in &g.problems {
            ui.label(RichText::new(p.clone()).color(BAD));
        }
        for w in &g.warnings {
            ui.label(RichText::new(format!("Note: {w}")).color(WARN));
        }
        if g.usable() && g.warnings.is_empty() {
            ui.label(RichText::new("Everything the port needs is there.").color(GOOD));
        }
    }

    fn card_page(&mut self, ui: &mut egui::Ui) {
        heading(ui, "Your SD card");
        ui.label("The card from your Wii U, in this PC. It must be formatted FAT32 (the Wii U's homebrew needs it).");
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Look again").clicked() {
                self.refresh_drives();
            }
            ui.checkbox(&mut self.show_all_drives, "Show every drive");
        });
        ui.add_space(4.0);
        let list: Vec<drives::Drive> = self.drives.iter().filter(|d| self.show_all_drives || d.removable).cloned().collect();
        if list.is_empty() {
            ui.label(RichText::new("No SD card found. Put it in and press Look again.").color(WARN));
        }
        for d in list {
            let chosen = self.card.as_ref().is_some_and(|c| c.root == d.root);
            let text = format!("{}   {}", d.name(), if d.fat32() { "FAT32".to_string() } else { d.filesystem.clone() });
            if ui.radio(chosen && !self.build_only, text).clicked() {
                self.build_only = false;
                self.card_state = Some(drives::inspect_card(&d.root));
                self.card = Some(d);
            }
        }
        ui.add_space(4.0);
        ui.checkbox(&mut self.build_only, "Don't copy to a card now (build on this PC only)");
        ui.add_space(10.0);
        if self.build_only {
            ui.label("The Wii U files will be built in the work folder. Run the installer again with the card in to copy them.");
            return;
        }
        let Some(c) = self.card.clone() else { return };
        if !c.fat32() {
            ui.label(
                RichText::new(format!(
                    "This card is {} - the Wii U needs FAT32. Cards over 32 GB come as exFAT: format the card FAT32 \
                     (for example with the free tool \"guiformat\"), which wipes it.",
                    if c.filesystem.is_empty() { "not formatted".to_string() } else { c.filesystem.clone() }
                ))
                .color(BAD),
            );
        }
        if let Some(s) = &self.card_state {
            if s.aroma {
                ui.label(RichText::new("Aroma is set up on this card.").color(GOOD));
            } else {
                ui.label(RichText::new("No Aroma found on this card (wiiu\\environments\\aroma). Set up Aroma first.").color(WARN));
                if ui.link("Open the Wii U homebrew guide (wiiu.hacks.guide)").clicked() {
                    update::open("https://wiiu.hacks.guide/");
                }
            }
            match &s.installed {
                Some(v) => {
                    ui.label(format!(
                        "An earlier install is on the card (version {}, {}): it will be updated. Your {} save files are backed up first and kept.",
                        v.get("installer").and_then(|x| x.as_str()).unwrap_or("?"),
                        v.get("installed").and_then(|x| x.as_str()).unwrap_or("?"),
                        s.saves
                    ));
                }
                None if s.has_pack => {
                    ui.label(format!("A copy made by hand is on the card: it will be updated. Your {} save files are backed up first and kept.", s.saves));
                }
                None => {}
            }
        }
    }

    fn options_page(&mut self, ui: &mut egui::Ui) {
        heading(ui, "Options");
        ui.add_space(6.0);
        let mut changed = false;
        ui.label(RichText::new("What to build").strong());
        changed |= ui.radio_value(&mut self.saved.options.quick, false, "The whole world: every town, city, cave and dungeon").changed();
        changed |= ui.radio_value(&mut self.saved.options.quick, true, "Quick test: Whiterun, Riverwood and Helgen only").changed();
        ui.add_enabled_ui(!self.saved.options.quick, |ui| {
            changed |= ui.checkbox(&mut self.saved.options.solstheim, "Include Solstheim (about 8 GB more: needs a card bigger than 32 GB)").changed();
        });
        ui.add_space(8.0);
        ui.label(RichText::new("Texture quality").strong());
        for q in [Quality::Low, Quality::Standard, Quality::High] {
            changed |= ui.radio_value(&mut self.saved.options.quality, q, q.label()).changed();
        }
        ui.add_space(8.0);
        ui.label(RichText::new("Work folder").strong());
        ui.label("Where the game files are converted and the Wii U files built. Choose a drive with plenty of room.");
        ui.horizontal(|ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut self.work_text).desired_width(420.0));
            if r.lost_focus() {
                self.pc_free = drives::free_space(Path::new(&self.work_text));
            }
            #[cfg(windows)]
            if ui.button("Browse…").clicked() {
                if let Some(p) = rfd::FileDialog::new().set_title("Work folder").pick_folder() {
                    self.work_text = p.join("MudcrabWiiUPort").display().to_string();
                    self.pc_free = drives::free_space(&p);
                }
            }
        });
        if changed {
            self.saved.store();
        }
        ui.add_space(12.0);
        let o = &self.saved.options;
        let sd_need = o.sd_bytes();
        let pc_need = o.pc_bytes();
        ui.label(RichText::new("Space and time").strong());
        egui::Grid::new("space").num_columns(3).spacing([16.0, 4.0]).show(ui, |ui| {
            ui.label("On this PC");
            ui.label(format!("about {}", drives::gb(pc_need)));
            match self.pc_free {
                Some(f) if f < pc_need => ui.label(RichText::new(format!("only {} free", drives::gb(f))).color(BAD)),
                Some(f) => ui.label(RichText::new(format!("{} free", drives::gb(f))).color(GOOD)),
                None => ui.label("free space unknown"),
            };
            ui.end_row();
            if let (Some(c), false) = (&self.card, self.build_only) {
                // An earlier install is replaced, so its space counts as free.
                let reuse = if self.card_state.as_ref().is_some_and(|s| s.has_pack) { sd_need } else { 0 };
                ui.label("On the SD card");
                ui.label(format!("about {}", drives::gb(sd_need)));
                if c.free + reuse < sd_need {
                    ui.label(RichText::new(format!("only {} free", drives::gb(c.free))).color(BAD));
                } else {
                    ui.label(RichText::new(format!("{} free", drives::gb(c.free))).color(GOOD));
                }
                ui.end_row();
            }
            ui.label("Time");
            ui.label(if o.quick { "about 1 hour" } else { "several hours" });
            ui.label(RichText::new("(converting the game files is the slow part; you can pause)").weak());
            ui.end_row();
        });
        if self.saved.converted {
            ui.label(RichText::new("Your game files were converted before: that part is skipped.").weak());
        }
    }

    fn build_page(&mut self, ui: &mut egui::Ui) {
        heading(ui, "Install");
        ui.add_space(6.0);
        for (step, label) in STEPS {
            let st = self.states.get(&step).cloned().unwrap_or(StepState::Waiting);
            ui.horizontal(|ui| {
                let (icon, colour) = match &st {
                    StepState::Waiting => ("Waiting", Color32::GRAY),
                    StepState::Running => ("Working", Color32::from_rgb(220, 200, 140)),
                    StepState::Done => ("Done", GOOD),
                    StepState::Skipped => ("Skipped", Color32::GRAY),
                    StepState::Warning(_) => ("Done", WARN),
                    StepState::Failed(_) => ("Failed", BAD),
                };
                ui.add_sized([70.0, 18.0], egui::Label::new(RichText::new(icon).color(colour).strong()));
                ui.label(RichText::new(label).size(15.0));
                match &st {
                    StepState::Warning(w) | StepState::Failed(w) => {
                        ui.label(RichText::new(w).color(colour));
                    }
                    StepState::Skipped => {
                        ui.label(RichText::new("(not needed)").weak());
                    }
                    _ => {}
                }
            });
            if st == StepState::Running {
                let (bar, detail) = match self.progress.get(&step) {
                    Some((f, text, left)) => {
                        let bar = match f {
                            Some(f) => egui::ProgressBar::new(*f).show_percentage(),
                            None => egui::ProgressBar::new(0.0).animate(true),
                        };
                        let short: String = text.chars().take(90).collect();
                        let detail = match left {
                            Some(l) => format!("{short}   (about {l} left)"),
                            None => short,
                        };
                        (bar, detail)
                    }
                    None => (egui::ProgressBar::new(0.0).animate(true), String::new()),
                };
                ui.add(bar.desired_width(560.0));
                ui.label(RichText::new(detail).small().weak());
            }
        }
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if self.running() {
                if ui.button("Pause").clicked() {
                    if let Some(c) = &self.ctrl {
                        c.request_pause();
                    }
                }
                ui.label(RichText::new("Pause stops the current step; Resume carries on, even after closing the installer.").weak());
            } else {
                match &self.finished {
                    Some(Ok(())) => {
                        ui.label(RichText::new("Done!").color(GOOD).size(18.0));
                    }
                    Some(Err(e)) if e == tasks::PAUSED => {
                        if ui.add(egui::Button::new(RichText::new("Resume").size(18.0)).min_size(egui::vec2(170.0, 38.0))).clicked() {
                            self.start();
                        }
                    }
                    Some(Err(_)) => {
                        if ui.add(egui::Button::new(RichText::new("Try again").size(18.0)).min_size(egui::vec2(170.0, 38.0))).clicked() {
                            self.start();
                        }
                    }
                    None => {
                        let text = if self.saved.unfinished { "Carry on installing" } else { "Install" };
                        if ui.add(egui::Button::new(RichText::new(text).size(18.0)).min_size(egui::vec2(170.0, 38.0))).clicked() {
                            self.start();
                        }
                    }
                }
            }
        });
        if let Some(Ok(())) = &self.finished {
            ui.add_space(6.0);
            if self.build_only {
                ui.label("The Wii U files are built. Run the installer again with your SD card in to copy them over.");
            } else {
                ui.label(RichText::new("Next, on your Wii U").strong());
                ui.label("1.  Safely remove the SD card and put it in the Wii U.");
                ui.label("2.  Start the Wii U with Aroma.");
                ui.label(format!("3.  Open \"{}\" from the Wii U Menu.", paths::APP_NAME));
            }
        }
        ui.add_space(10.0);
        egui::CollapsingHeader::new("Details").default_open(false).show(ui, |ui| {
            egui::ScrollArea::vertical().max_height(180.0).stick_to_bottom(true).show(ui, |ui| {
                for l in &self.log {
                    ui.label(RichText::new(l).monospace().small());
                }
            });
        });
    }

    fn tools(&mut self, ui: &mut egui::Ui) {
        ui.separator();
        ui.label(RichText::new("Help").strong());
        if ui
            .button("Make a bug report")
            .on_hover_text("The logs and a few facts about this PC, in a zip on your Desktop. No game files or saves.")
            .clicked()
        {
            self.message = Some(match report::make(&self.report_facts()) {
                Ok(p) => {
                    report::reveal(&p);
                    format!("Saved {}", p.display())
                }
                Err(e) => format!("Could not make the report: {e}"),
            });
        }
        if ui.button("Open the log folder").clicked() {
            report::reveal(&PathBuf::from(self.work_text.trim()).join("logs").join("installer.log"));
        }
        ui.add_space(6.0);
        ui.label(RichText::new("Saves").strong());
        if self.backups.is_empty() {
            ui.label(RichText::new("No backups yet").weak());
        } else {
            let names: Vec<String> = self.backups.iter().map(|p| p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()).collect();
            egui::ComboBox::from_id_salt("backup").selected_text(names.get(self.backup_pick).cloned().unwrap_or_default()).show_ui(ui, |ui| {
                for (i, n) in names.iter().enumerate() {
                    ui.selectable_value(&mut self.backup_pick, i, n);
                }
            });
            let can = self.card.is_some() && !self.running();
            if ui.add_enabled(can, egui::Button::new("Restore to the SD card")).clicked() {
                if let (Some(b), Some(c)) = (self.backups.get(self.backup_pick), &self.card) {
                    let target = c.root.join("wiiu").join("mudcrab");
                    self.message = Some(match tasks::restore_saves(b, &target) {
                        Ok(n) => format!("Put back {n} files"),
                        Err(e) => format!("Could not restore: {e}"),
                    });
                }
            }
        }
        if let Some(m) = &self.message {
            ui.add_space(4.0);
            ui.label(RichText::new(m).small());
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.pump();
        if self.running() {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        // A newer installer: a banner along the top.
        let release = self.update.lock().unwrap().as_ref().and_then(|r| r.as_ref().ok().and_then(|o| o.as_ref().map(|r| (r.version.clone(), r.page.clone(), r.notes.clone()))));
        if let Some((v, page, notes)) = release {
            egui::Panel::top("update").show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("A newer version ({v}) is available.")).color(WARN));
                    if ui.button("Download it").on_hover_text(notes).clicked() {
                        update::open(&page);
                    }
                });
            });
        }
        egui::Panel::left("steps").resizable(false).exact_size(190.0).show(ui, |ui| {
            ui.add_space(10.0);
            ui.label(RichText::new(paths::APP_NAME).strong().size(17.0));
            ui.label(RichText::new(format!("Version {} installer", paths::version_label())).weak().small());
            ui.add_space(14.0);
            for (index, (p, name)) in PAGES.iter().enumerate() {
                let here = self.page == *p;
                let text = if here { RichText::new(format!(">  {name}")).strong() } else { RichText::new(format!("    {name}")) };
                // Earlier pages can be revisited; later ones once the ones before are done.
                let open = !self.running() && PAGES[..index].iter().all(|x| self.can_leave(x.0));
                if ui.add_enabled(open || here, egui::Button::new(text).frame(false)).clicked() {
                    self.page = *p;
                }
            }
            ui.add_space(20.0);
            self.tools(ui);
        });
        egui::Panel::bottom("nav").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let index = PAGES.iter().position(|x| x.0 == self.page).unwrap_or(0);
                if index > 0 && !self.running() && ui.button("<  Back").clicked() {
                    self.page = PAGES[index - 1].0;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if index + 1 < PAGES.len() {
                        let ok = self.can_leave(self.page);
                        if ui.add_enabled(ok, egui::Button::new("Next  >")).clicked() {
                            self.page = PAGES[index + 1].0;
                            if self.page == Page::Card || self.page == Page::Options {
                                self.refresh_drives();
                            }
                        }
                    }
                });
            });
            ui.add_space(6.0);
        });
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| match self.page {
                Page::Welcome => self.welcome(ui),
                Page::Game => self.game_page(ui),
                Page::Card => self.card_page(ui),
                Page::Options => self.options_page(ui),
                Page::Build => self.build_page(ui),
            });
        });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Closing mid-build: stop the tool so it does not run on unseen, and remember to resume.
        if let Some(c) = &self.ctrl {
            c.request_pause();
            self.saved.unfinished = true;
            self.saved.store();
        }
    }
}

fn main() -> eframe::Result<()> {
    let title = format!("{} {} Setup", paths::APP_NAME, paths::version_label());
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title(title.clone()).with_inner_size([900.0, 620.0]).with_min_inner_size([760.0, 520.0]),
        ..Default::default()
    };
    eframe::run_native(
        &title,
        options,
        Box::new(|cc| {
            cc.egui_ctx.set_visuals(egui::Visuals::dark());
            cc.egui_ctx.global_style_mut(|s| {
                s.text_styles.insert(egui::TextStyle::Body, egui::FontId::proportional(15.0));
                s.text_styles.insert(egui::TextStyle::Button, egui::FontId::proportional(15.0));
                s.spacing.item_spacing = egui::vec2(8.0, 6.0);
            });
            Ok(Box::new(App::new()))
        }),
    )
}
