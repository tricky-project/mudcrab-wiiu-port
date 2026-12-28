#[path = "../src/nif.rs"]
mod nif;
fn main() {
    for f in std::env::args().skip(1) {
        let d = std::fs::read(&f).unwrap();
        let n = nif::Nif::parse(&d).unwrap();
        let shapes = n.shapes().unwrap();
        println!("{f}: {} shapes", shapes.len());
        for s in &shapes {
            let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
            for v in &s.vertices {
                let m = &s.world; let p = [0, 1, 2].map(|r| m[r][0] * v.pos[0] + m[r][1] * v.pos[1] + m[r][2] * v.pos[2] + m[r][3]);
                for k in 0..3 { lo[k] = lo[k].min(p[k]); hi[k] = hi[k].max(p[k]); }
            }
            println!("  {} {} verts {} tris tex {:?} alpha {:?}/{} bounds {:.1?} .. {:.1?}", s.name, s.vertices.len(), s.triangles.len(), s.diffuse, s.alpha_test, s.alpha_blend, lo, hi);
        }
    }
}
