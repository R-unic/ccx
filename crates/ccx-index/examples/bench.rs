//! `cargo run --release -p ccx-index --example bench -- [projects_dir] [db]`: index the real history and time queries.
use std::sync::atomic::AtomicBool;
use std::time::Instant;

fn main() {
    let mut a = std::env::args().skip(1);
    let dir = a.next().map(std::path::PathBuf::from).or_else(|| std::env::var_os("USERPROFILE").map(|h| std::path::PathBuf::from(h).join(".claude").join("projects"))).expect("projects dir");
    let db = a.next().map(std::path::PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("ccx-index-bench.db"));
    let _ = std::fs::remove_file(&db);
    let bytes: u64 = ccx_index::history_files(&dir).iter().filter_map(|p| std::fs::metadata(p).ok()).map(|m| m.len()).sum();
    let mut ix = ccx_index::Index::open(&db).unwrap();
    let t = Instant::now();
    let p = ix.update(&dir, ccx_index::Options::default(), &AtomicBool::new(false)).unwrap();
    println!("first index: {:?}  files {}  rows {}  history {:.1} MB  db {:.1} MB", t.elapsed(), p.files_seen, p.rows_added, bytes as f64 / 1e6, std::fs::metadata(&db).map(|m| m.len()).unwrap_or(0) as f64 / 1e6);
    let t = Instant::now();
    ix.update(&dir, ccx_index::Options::default(), &AtomicBool::new(false)).unwrap();
    println!("no-change update: {:?}", t.elapsed());
    for q in ["cargo test", "tool:Bash git", "file:chat.rs", "\"permission mode\"", "role:user after:2026-11-01"] {
        let t = Instant::now();
        let h = ix.search(q, 50).unwrap();
        println!("{q:<32} {:>4} hits  {:?}", h.len(), t.elapsed());
    }
    let t = Instant::now();
    let tot = ix.usage_total(0).unwrap();
    println!("usage_total {:?}: {} msgs, {} tokens", t.elapsed(), tot.messages, tot.all());
}
