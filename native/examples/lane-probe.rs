//! Only `lane.rs`, without the rest of Nexus: how large is it by itself, and
//! what does reading one page cost? `lane-probe <page.html> <id> lean|full`
#[path = "../src/lane.rs"]
#[allow(dead_code)]
mod lane;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let html = std::fs::read_to_string(&a[1]).expect("a page");
    let start = std::time::Instant::now();
    let page = lane::Page::parse(&html, &a[2], a[3] == "full");
    let text = page.read(&a[2]).expect("the element");
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let peak = status
        .lines()
        .find(|l| l.starts_with("VmHWM"))
        .unwrap_or("");
    println!("{} read {:?} in {ms:.2} ms, {peak}", a[3], text);
}
