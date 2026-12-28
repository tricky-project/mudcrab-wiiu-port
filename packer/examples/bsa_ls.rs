#[path = "../src/bsa.rs"]
mod bsa;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let ar = bsa::Archive::open(std::path::Path::new(&a[1])).unwrap();
    for e in &ar.entries { if e.path.contains(&a[2]) { println!("{}", e.path); } }
}
