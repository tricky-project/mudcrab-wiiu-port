//! Copies files out of Skyrim's archives, for looking at them elsewhere:
//!   cargo run --release --example extract -- <Data folder> <output folder> <text in the path>...
//! e.g. ... "actors/dragon/character assets" "actors/frostbitespider/character assets"
#[path = "../src/bsa.rs"]
#[allow(dead_code)]
mod bsa;

use std::path::Path;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 4 {
        eprintln!("usage: extract <Skyrim Data folder> <output folder> <path text>...");
        return;
    }
    let data = Path::new(&args[1]);
    let out = Path::new(&args[2]);
    let wants: Vec<String> = args[3..].iter().map(|w| w.replace('\\', "/").to_ascii_lowercase()).collect();
    let mut total = 0;
    for name in ["Skyrim - Meshes0.bsa", "Skyrim - Meshes1.bsa", "Skyrim - Animations.bsa", "Skyrim - Interface.bsa", "Skyrim - Sounds.bsa"] {
        let Ok(arc) = bsa::Archive::open(&data.join(name)) else { continue };
        for e in &arc.entries {
            if !wants.iter().any(|w| e.path.contains(w.as_str())) {
                continue;
            }
            match arc.read(e) {
                Ok(bytes) => {
                    let to = out.join(&e.path);
                    let _ = std::fs::create_dir_all(to.parent().unwrap());
                    if std::fs::write(&to, bytes).is_ok() {
                        total += 1;
                    }
                }
                Err(err) => eprintln!("{}: {err}", e.path),
            }
        }
    }
    println!("copied {total} files to {}", out.display());
}
