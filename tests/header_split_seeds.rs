//! Every committed `header_split` seed (`tests/fixtures/incremental/`
//! `header_split_*.seed`), replayed through the target's oracle
//! (`support/header_oracle.rs`), so that `cargo test` checks both sides of
//! each `header()` call on them without a fuzzer: a hold needs bytes that
//! can change the error, and an error given must be one no bytes change,
//! under the largest sample limit they can bring too.

#[path = "support/header_oracle.rs"]
mod header_oracle;
#[path = "support/held.rs"]
mod held;
#[path = "support/inconsistent.rs"]
mod inconsistent;
#[path = "support/pieces.rs"]
mod pieces;
#[path = "support/replaceable.rs"]
mod replaceable;

use std::path::Path;

#[test]
fn every_header_split_seed_passes_the_oracle() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/incremental");
    let mut seeds: Vec<_> = std::fs::read_dir(&dir)
        .expect("the incremental fixtures")
        .map(|entry| entry.expect("a directory entry").path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("header_split_") && name.ends_with(".seed"))
        })
        .collect();
    seeds.sort();
    // The committed seeds, so that a lost glob does not pass on nothing.
    assert!(
        seeds.len() >= 13,
        "{} seeds in {}",
        seeds.len(),
        dir.display()
    );
    for seed in &seeds {
        let input = std::fs::read(seed).expect("a seed");
        let name = seed.file_name().unwrap().to_string_lossy().into_owned();
        if let Err(panic) = std::panic::catch_unwind(|| header_oracle::run(&input)) {
            let message = panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default();
            panic!("{name}: {message}");
        }
    }
}
