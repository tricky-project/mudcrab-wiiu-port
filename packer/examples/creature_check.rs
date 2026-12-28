//! Checks creature meshes against their skeletons: every skinned bone should be in the .hkx.
//! cargo run --release --example creature_check -- <mesh.nif> <skeleton.hkx> [more.nif...]
#[path = "../src/hkx.rs"]
mod hkx;
#[path = "../src/nif.rs"]
mod nif;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let skel_data = std::fs::read(&args[1]).expect("skeleton");
    let pf = hkx::Packfile::parse(&skel_data).expect("hkx parse");
    let sk = hkx::skeleton(&pf).expect("skeleton");
    println!("{}: {} bones (first {:?})", args[1].rsplit('/').nth(1).unwrap_or(""), sk.bones.len(), sk.bones.first());
    for m in std::iter::once(&args[0]).chain(args[2..].iter()) {
        let d = std::fs::read(m).expect("mesh");
        let n = nif::Nif::parse(&d).expect("nif");
        let shapes = n.shapes().expect("shapes");
        let (mut verts, mut tris, mut missing) = (0, 0, std::collections::BTreeSet::new());
        for s in &shapes {
            verts += s.vertices.len();
            tris += s.triangles.len();
            for b in &s.bones {
                if !sk.bones.iter().any(|x| x.eq_ignore_ascii_case(b)) {
                    missing.insert(b.clone());
                }
            }
        }
        println!("  {}: {} shapes, {} verts, {} tris, skinned {}, bones missing from skeleton: {:?}",
            m.rsplit('/').next().unwrap(), shapes.len(), verts, tris, shapes.iter().filter(|s| !s.bones.is_empty()).count(), missing);
        for s in &shapes {
            println!("     {} ({} bones, tex {:?})", s.name, s.bones.len(), s.diffuse.as_deref().unwrap_or("-"));
        }
    }
}
