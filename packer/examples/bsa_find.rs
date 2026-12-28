#[path = "../src/bsa.rs"]
mod bsa;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let arc = bsa::Archive::open(std::path::Path::new(&a[1])).unwrap();
    let mut n = 0;
    for e in &arc.entries { if e.path.contains(a[2].as_str()) { n += 1; if n <= 20 { println!("{}", e.path); } } }
    println!("{n} matches of {}", arc.entries.len());
}
