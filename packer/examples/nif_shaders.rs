#[path = "../src/nif.rs"]
mod nif;
fn main() {
    for f in std::env::args().skip(1) {
        let d = std::fs::read(&f).unwrap();
        let n = nif::Nif::parse(&d).unwrap();
        for s in n.shapes().unwrap() {
            println!("{f}: {} type {} tint {:?} alpha {:?}/{} slots {:?}", s.name, s.shader_type, s.tint, s.alpha_test, s.alpha_blend, s.texture_slots.iter().filter(|t| !t.is_empty()).collect::<Vec<_>>());
        }
    }
}
