//! Embeds the tools the installer runs (the converter, the packer and the Wii U app) when
//! MUDCRAB_PAYLOAD names the folder holding them. Without it the installer looks for them in a
//! `payload` folder next to itself (handy while developing).

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

const FILES: [&str; 3] = ["converter.exe", "wiiu-pack.exe", "mudcrab_wiiu.wuhb"];

fn main() {
    println!("cargo:rerun-if-env-changed=MUDCRAB_PAYLOAD");
    println!("cargo:rerun-if-env-changed=MUDCRAB_UPDATE_REPO");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let mut code = String::from("pub static FILES: &[(&str, &[u8])] = &[\n");
    if let Ok(dir) = env::var("MUDCRAB_PAYLOAD") {
        for name in FILES {
            let p = Path::new(&dir).join(name);
            println!("cargo:rerun-if-changed={}", p.display());
            match p.canonicalize() {
                Ok(full) => code.push_str(&format!("    ({name:?}, include_bytes!({:?})),\n", full.display().to_string())),
                Err(_) => println!("cargo:warning=MUDCRAB_PAYLOAD has no {name}: the installer will look next to itself"),
            }
        }
    }
    code.push_str("];\n");
    fs::write(out.join("payload.rs"), code).unwrap();
}
