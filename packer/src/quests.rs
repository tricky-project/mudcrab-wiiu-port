//! Quests: Mudcrab's quest scripts (quests/*.txt), compiled into `quests.txt` for the console.
//!
//! A script stages a quest with Skyrim's own data: places are Skyrim's quest markers (by editor
//! ID, `@MQ101RalofMarker6`), lines are Skyrim's own lines found by their text and voiced from the
//! game's voice files, and the people are Skyrim's placed NPCs (or new ones added to an area).
//! The packer resolves all of that here; the console only follows the result.
//!
//! The source language, one statement per line (`#` comments):
//!   quest ID "Name"                    a quest (the name defaults to Skyrim's)
//!   objective ID N ["text"]            an objective (the text defaults to Skyrim's)
//!   anims KIND NAME EVENT CLIP FPS once|loop
//!                                      a named clip for every quest area ("human" or a creature
//!                                      folder such as "dragon"); EVENT is Skyrim's idle name,
//!                                      for reference only
//!   area PREFIX                        the area the following declarations are about
//!   switch REF                         an enable marker the script turns on and off
//!   named REF                          a placed object the script moves, hides or opens
//!   remove REF                         a placed object left out of every pack
//!   actor NAME REF                     a placed NPC (packed even if it starts disabled)
//!   actor NAME new BASE MARKER         a new, hidden NPC of that base at the marker
//!   thread NAME ... (commands)         a script thread; see quest.c for the commands
//! In commands, `@REF` becomes "x y z heading" (render units, radians; `@REF+dx,dy,dz[,h]` moves
//! it by Creation units and can set the heading), `@@REF` the positions
//! of REF and every marker linked after it, and quoted text in say commands becomes a line.
//!
//! Output (`quests.txt`): resolved commands, plus
//!   line N INFO FOLDERS COUNT "text"...    a line: voice folders that have it (comma list)
//!   actor NAME AREA REF                    who a name means in each area
//!   give FORM                              items quests hand out (added to items.bin)

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::actors::QuestNeeds;
use crate::dialogue::Shared;
use crate::objects::{Switches, UNIT_SCALE};
use crate::patrols::Links;
use crate::records::Records;

const SOURCES: [(&str, &str); 1] = [("mq101.txt", include_str!("../quests/mq101.txt"))];
/// Quests whose lines a script may use, searched in this order.
const LINE_QUESTS: [&str; 6] = ["MQ101", "MQ101DragonAttack", "MQ102", "MQ102A", "MQ102B", "MQ103"];
/// Skyrim's playable races, in the order the console's race menu lists them.
pub const RACES: [u32; 10] = [0x13740, 0x13741, 0x13742, 0x13743, 0x13744, 0x13745, 0x13746, 0x13747, 0x13748, 0x13749];
const NEW_ACTOR_BASE: u32 = 0xFE00_0000;

/// What the quests need of each area, by prefix.
#[derive(Default)]
pub struct AreaNeeds {
    pub actors: QuestNeeds,
    pub switches: Switches,
}

#[derive(Default)]
pub struct Compiled {
    pub areas: HashMap<String, AreaNeeds>,
    /// Items the quests give.
    pub items: Vec<u32>,
    pub text: String,
    pub warnings: Vec<String>,
    pub lines: usize,
    /// References taken out of the world in every area (`remove REF`).
    pub removed: Vec<u32>,
}

fn tokens(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut in_token = false;
    for c in line.chars() {
        if quoted {
            if c == '"' {
                quoted = false;
                out.push(format!("\"{cur}\""));
                cur.clear();
                in_token = false;
            } else {
                cur.push(c);
            }
        } else if c == '"' {
            quoted = true;
            in_token = true;
        } else if c == '#' && !in_token {
            break;
        } else if c.is_whitespace() {
            if in_token {
                out.push(std::mem::take(&mut cur));
                in_token = false;
            }
        } else {
            cur.push(c);
            in_token = true;
        }
    }
    if in_token && !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn unquote(s: &str) -> Option<&str> {
    s.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
}

/// Creation position and z rotation -> render "x y z heading".
fn place(p: [f32; 3], rot_z: f32) -> [f32; 4] {
    let v = shared::coordinates::creation_to_runtime_vector(p).map(|v| v / UNIT_SCALE);
    [v[0], v[1], v[2], rot_z]
}

fn voice_folder(recs: &mut Records, npc: u32) -> String {
    let mut id = npc;
    for _ in 0..6 {
        let Some(r) = recs.get(id) else { break };
        if let Some(v) = r.form(b"VTCK") {
            return recs.get(v).and_then(|t| t.zstring(b"EDID")).unwrap_or_default().to_ascii_lowercase();
        }
        // A levelled list or a template: their first entry.
        match r.kind.as_str() {
            "LVLN" => match r.all(b"LVLO").find(|d| d.len() >= 8).map(|d| u32::from_le_bytes(d[4..8].try_into().unwrap())) {
                Some(n) => id = n,
                None => break,
            },
            _ => match r.form(b"TPLT") {
                Some(t) => id = t,
                None => break,
            },
        }
    }
    String::new()
}

struct Line {
    info: u32,
    folders: Vec<String>,
    texts: Vec<(String, u16)>,
}

pub fn compile(links: &Links, talk: &mut Option<Shared>, recs: &mut Records, out_dir: &Path) -> Compiled {
    let mut c = Compiled::default();
    let quests: Vec<u32> = talk.as_ref().map(|t| LINE_QUESTS.iter().filter_map(|q| t.quest(q)).collect()).unwrap_or_default();
    let mut lines: Vec<Line> = Vec::new();
    let mut line_of: HashMap<u32, usize> = HashMap::new();
    let mut aliases: HashMap<String, Vec<(String, u32, u32)>> = HashMap::new(); // name -> (area, ref, base)
    let mut new_count = 0u32;
    let mut body = String::new();
    let mut area = String::new();
    let mut items: HashSet<u32> = HashSet::new();
    let mut all_anims: Vec<(String, String, String, f32, bool)> = Vec::new();

    let resolve_ref = |name: &str| -> Option<u32> { links.find(name) };
    let warn = |c: &mut Compiled, s: String| {
        if c.warnings.len() < 60 {
            c.warnings.push(s);
        }
    };

    for (file, source) in SOURCES {
        for (n, raw) in source.lines().enumerate() {
            let t = tokens(raw);
            if t.is_empty() {
                continue;
            }
            let at = format!("{file}:{}", n + 1);
            // Indented lines are commands of the thread above; the rest are declarations.
            let command = raw.starts_with(' ') || raw.starts_with('\t');
            match if command { "" } else { t[0].as_str() } {
                "quest" if t.len() >= 2 => {
                    let name = t.get(2).and_then(|s| unquote(s)).map(str::to_string).or_else(|| {
                        let tk = talk.as_ref()?;
                        tk.quest(&t[1]).and_then(|q| tk.quest_text(q, None))
                    });
                    body.push_str(&format!("quest {} \"{}\"\n", t[1], name.unwrap_or_else(|| t[1].clone())));
                    // Its journal: what Skyrim's quest log says at each stage.
                    if let Some(tk) = talk.as_ref() {
                        if let Some(q) = tk.quest(&t[1]) {
                            for (stage, text) in tk.quest_logs(q) {
                                body.push_str(&format!("log {} {stage} \"{}\"\n", t[1], text.replace('"', "'").replace('\n', " ")));
                            }
                        }
                    }
                }
                "objective" if t.len() >= 3 => {
                    let index: i32 = t[2].parse().unwrap_or(0);
                    let text = t.get(3).and_then(|s| unquote(s)).map(str::to_string).or_else(|| {
                        let tk = talk.as_ref()?;
                        tk.quest(&t[1]).and_then(|q| tk.quest_text(q, Some(index)))
                    });
                    match text {
                        Some(text) => body.push_str(&format!("objective_text {} {index} \"{text}\"\n", t[1])),
                        None => warn(&mut c, format!("{at}: no text for objective {} {index}", t[1])),
                    }
                }
                "anims" if t.len() >= 7 => {
                    let fps: f32 = t[5].parse().unwrap_or(15.0);
                    all_anims.push((t[1].clone(), t[2].clone(), t[4].clone(), fps, t[6] == "once"));
                }
                "area" if t.len() >= 2 => {
                    area = t[1].clone();
                    c.areas.entry(area.clone()).or_default();
                }
                "remove" if t.len() >= 2 => match resolve_ref(&t[1]) {
                    Some(id) => c.removed.push(id),
                    None => warn(&mut c, format!("{at}: no reference {}", t[1])),
                },
                "switch" | "named" if t.len() >= 2 => match resolve_ref(&t[1]) {
                    Some(id) => {
                        let a = c.areas.entry(area.clone()).or_default();
                        if t[0] == "switch" {
                            a.switches.markers.push(id);
                            body.push_str(&format!("switch_name {} {id:08X}\n", t[1]));
                        } else {
                            a.switches.named.push(id);
                            body.push_str(&format!("object {} {area} {id:08X}\n", t[1]));
                        }
                    }
                    None => warn(&mut c, format!("{at}: no reference {}", t[1])),
                },
                "actor" if t.len() >= 3 => {
                    let name = t[1].clone();
                    if t[2] == "new" && t.len() >= 5 {
                        let base = links.base_edid.get(&t[3]).copied().or_else(|| u32::from_str_radix(&t[3], 16).ok());
                        let marker = resolve_ref(&t[4]).and_then(|m| links.refs.get(&m).copied());
                        match (base, marker) {
                            (Some(base), Some(m)) => {
                                new_count += 1;
                                let id = NEW_ACTOR_BASE + new_count;
                                let a = c.areas.entry(area.clone()).or_default();
                                a.actors.new_people.push((id, base, m.pos, m.rot[2]));
                                a.actors.references.insert(id);
                                aliases.entry(name.clone()).or_default().push((area.clone(), id, base));
                                body.push_str(&format!("actor {name} {area} {id:08X}\n"));
                            }
                            _ => warn(&mut c, format!("{at}: actor {name}: no base {} or marker {}", t[3], t[4])),
                        }
                    } else {
                        match resolve_ref(&t[2]) {
                            Some(id) => {
                                let base = links.refs.get(&id).map_or(0, |r| r.base);
                                c.areas.entry(area.clone()).or_default().actors.references.insert(id);
                                aliases.entry(name.clone()).or_default().push((area.clone(), id, base));
                                body.push_str(&format!("actor {name} {area} {id:08X}\n"));
                            }
                            None => warn(&mut c, format!("{at}: actor {name}: no reference {}", t[2])),
                        }
                    }
                }
                _ => {
                    // A command (or "thread"/"end"): resolve its arguments.
                    let cmd = t[0].as_str();
                    let triples = matches!(cmd, "cart_route" | "fly");
                    let mut out: Vec<String> = Vec::new();
                    // The speaker, for lines.
                    let speaker = if matches!(cmd, "say" | "sayw" | "sayrace") { t.get(1).cloned() } else { None };
                    for (k, a) in t.iter().enumerate() {
                        if let Some(r) = a.strip_prefix("@@") {
                            match resolve_ref(r) {
                                Some(id) => {
                                    let mut chain = vec![id];
                                    chain.extend(links.chain(id, 64));
                                    for m in chain {
                                        if let Some(info) = links.refs.get(&m) {
                                            let p = place(info.pos, info.rot[2]);
                                            out.push(format!("{:.3} {:.3} {:.3}", p[0], p[1], p[2]));
                                        }
                                    }
                                }
                                None => warn(&mut c, format!("{at}: no reference {r}")),
                            }
                        } else if let Some(r) = a.strip_prefix('@') {
                            // `@REF+dx,dy,dz[,h]`: offset from the marker in Creation units (world
                            // axes), and optionally an absolute heading (radians, Creation's).
                            let (r, offset) = match r.split_once('+') {
                                Some((name, rest)) => {
                                    let v: Vec<f32> = rest.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                                    (name, v)
                                }
                                None => (r, Vec::new()),
                            };
                            match resolve_ref(r).and_then(|id| links.refs.get(&id).copied()) {
                                Some(mut info) => {
                                    for k in 0..3.min(offset.len()) {
                                        info.pos[k] += offset[k];
                                    }
                                    if offset.len() >= 4 {
                                        info.rot[2] = offset[3];
                                    }
                                    let p = place(info.pos, info.rot[2]);
                                    if triples {
                                        out.push(format!("{:.3} {:.3} {:.3}", p[0], p[1], p[2]));
                                    } else {
                                        out.push(format!("{:.3} {:.3} {:.3} {:.4}", p[0], p[1], p[2], p[3]));
                                    }
                                }
                                None => {
                                    warn(&mut c, format!("{at}: no reference {r}"));
                                    out.push("0 0 0 0".into());
                                }
                            }
                        } else if let (Some(text), true) = (unquote(a), matches!(cmd, "say" | "sayw" | "sayrace" | "friend_say") && k == t.len() - 1) {
                            // A line, by its text.
                            let Some(tk) = talk.as_mut() else {
                                out.push("-1".into());
                                continue;
                            };
                            let Some((info, topic)) = tk.find_line(&quests, text) else {
                                warn(&mut c, format!("{at}: no line \"{text}\""));
                                out.push("-1".into());
                                continue;
                            };
                            // The race variants of the same topic, or the one line.
                            let wanted: Vec<u32> = if cmd == "sayrace" {
                                let infos = tk.topic_infos(topic);
                                let by_race: HashMap<u32, u32> = infos.iter().filter_map(|&i| tk.info_race(i).map(|r| (r, i))).collect();
                                let fallback = infos.iter().copied().find(|&i| tk.info_race(i).is_none()).unwrap_or(info);
                                RACES.iter().map(|r| by_race.get(r).copied().unwrap_or(fallback)).collect()
                            } else {
                                vec![info]
                            };
                            let mut indices = Vec::new();
                            for i in wanted {
                                let idx = match line_of.get(&i) {
                                    Some(&x) => x,
                                    None => {
                                        let (voice_id, texts) = tk.line(i);
                                        let folders = tk.voice_folders(voice_id);
                                        lines.push(Line { info: voice_id, folders, texts });
                                        line_of.insert(i, lines.len() - 1);
                                        lines.len() - 1
                                    }
                                };
                                indices.push(idx.to_string());
                            }
                            out.push(indices.join(" "));
                            // Voices: the speaker's own folder when it has the line, else whoever does.
                            let wanted_folders: Vec<String> = match (&speaker, cmd) {
                                (_, "friend_say") => ["ralof", "hadvar"].iter().filter_map(|n| aliases.get(*n).and_then(|v| v.first()).map(|a| voice_folder(recs, a.2))).collect(),
                                (Some(s), _) => aliases.get(s).and_then(|v| v.first()).map(|a| vec![voice_folder(recs, a.2)]).unwrap_or_default(),
                                _ => Vec::new(),
                            };
                            let last = out.len() - 1;
                            let first_idx: Vec<usize> = out[last].split(' ').filter_map(|x| x.parse().ok()).collect();
                            let mut chosen = Vec::new();
                            for want in &wanted_folders {
                                let have = first_idx.first().map(|&i| lines[i].folders.contains(want)).unwrap_or(false);
                                let f = if have { want.clone() } else { first_idx.first().and_then(|&i| lines[i].folders.first().cloned()).unwrap_or_else(|| want.clone()) };
                                chosen.push(if f.is_empty() { "-".to_string() } else { f });
                            }
                            for &i in &first_idx {
                                for f in &chosen {
                                    let line = &lines[i];
                                    let f = if line.folders.contains(f) { f.clone() } else { line.folders.first().cloned().unwrap_or_default() };
                                    for (_, n) in &line.texts {
                                        if !f.is_empty() {
                                            tk.want_voice(&f, line.info, *n);
                                        }
                                    }
                                }
                            }
                            for f in chosen {
                                out.push(f);
                            }
                        } else {
                            if cmd == "give" && k == 1 {
                                if let Ok(f) = u32::from_str_radix(a, 16) {
                                    items.insert(f);
                                }
                            }
                            out.push(a.clone());
                        }
                    }
                    body.push_str(&out.join(" "));
                    body.push('\n');
                }
            }
        }
    }
    // Named clips go to every area the quests use.
    for a in c.areas.values_mut() {
        a.actors.animations = all_anims.clone();
    }
    let mut text = String::from("# Mudcrab quests (written by wiiu-pack)\n");
    for (i, l) in lines.iter().enumerate() {
        let folders = if l.folders.is_empty() { "-".to_string() } else { l.folders.join(",") };
        text.push_str(&format!("line {i} {:08x} {folders} {}", l.info, l.texts.len()));
        for (s, n) in &l.texts {
            text.push_str(&format!(" {n} \"{}\"", s.replace('"', "'")));
        }
        text.push('\n');
    }
    text.push_str(&body);
    c.lines = lines.len();
    c.items = items.into_iter().collect();
    c.items.sort();
    c.text = text;
    if let Err(e) = std::fs::write(out_dir.join("quests.txt"), &c.text) {
        c.warnings.push(format!("quests.txt: {e}"));
    }
    c
}
