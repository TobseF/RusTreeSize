#[path = "../src/recycle.rs"]
mod recycle;
fn main() {
    let p: Vec<String> = std::env::args().skip(1).collect();
    let refs: Vec<&str> = p.iter().map(|s| s.as_str()).collect();
    println!("aborted: {}", recycle::recycle(&refs));
}
