//! No packaged fixture is a copy of a file the package leaves out.
//!
//! The files under `tests/fixtures/conformance/`, `jp2_real/`, `openjph/` and
//! `bench/` are kept out of the package: the conformance files are licensed
//! for conformance testing only, and the others are third-party or large. A
//! fixture made by mutating one of them (a fuzz find seeded from the
//! conformance set, say) would ship most of its bytes. This test fails where
//! any packaged file under `tests/fixtures/` shares a run of [`RUN`] bytes or
//! more with a left-out file, and names each pair with its longest run.
//!
//! The packaged set is `tests/fixtures/` minus the `exclude` entries of
//! `Cargo.toml` under it, read from the manifest, so `cargo package` need not
//! run. Where the left-out directories are absent (the package) it skips.
//!
//! Runs are found through windows of [`WINDOW`] bytes, and a window of fewer
//! than [`MIN_DISTINCT`] byte values is not compared. First-party files share
//! long runs of one or a few values with left-out ones (zero samples, packet
//! padding, flat image rows), up to 5139 bytes. Among the runs found through
//! a window of enough values, the longest a packaged file shares today is 174
//! bytes, JSON text in `icc/profiles.json` and
//! `conformance/jp2/icc_variants.json`, so a [`RUN`] of 256 sits above it. A
//! file made by mutating a left-out one shares runs of thousands of bytes.

#[path = "support/skip.rs"]
mod skip;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The shortest shared run that fails the test.
const RUN: usize = 256;

/// The window hashed on both sides. Windows of the packaged files are
/// indexed every [`STRIDE`] bytes, so a shared run of `WINDOW + STRIDE - 1`
/// bytes holds one indexed window whole, and every window of a left-out
/// file is looked up.
const WINDOW: usize = 128;
const STRIDE: usize = RUN - WINDOW + 1;

/// The fewest byte values a window must hold to be compared. Runs of one
/// value (zero samples, packet padding) or of a few (flat image rows) are
/// shared by unrelated files; coded data copied from a file is not.
const MIN_DISTINCT: usize = 32;

/// The base of the polynomial rolling hash, odd, mod 2^64.
const BASE: u64 = 0x100_0000_01b3;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// Every file under `dir`, as `(path relative to root, path)`.
fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, PathBuf)>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            walk(&path, root, out);
        } else {
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, path));
        }
    }
}

/// The `exclude` entries of `Cargo.toml` under `tests/fixtures/`, relative to
/// it: a directory ends in `/`. Panics on a glob there, which this reading
/// does not match.
fn excluded_fixtures() -> Vec<String> {
    let manifest =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")).unwrap();
    let start = manifest.find("\nexclude = [").expect("an exclude list");
    let list = &manifest[start..];
    let list = &list[..list.find("\n]").expect("the end of the exclude list")];
    let mut out = Vec::new();
    for line in list.lines().skip(1) {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        // The text between the first two quotes.
        let Some(entry) = line.split('"').nth(1) else {
            continue;
        };
        let entry = entry.trim_start_matches('/');
        if let Some(rel) = entry.strip_prefix("tests/fixtures/") {
            assert!(
                !rel.contains(['*', '?', '[']),
                "{entry}: a glob, which this test does not read"
            );
            out.push(rel.to_string());
        }
    }
    out
}

/// How many byte values occur in `bytes`.
fn distinct(bytes: &[u8]) -> usize {
    let mut seen = [false; 256];
    for &b in bytes {
        seen[usize::from(b)] = true;
    }
    seen.iter().filter(|&&s| s).count()
}

/// The hash of `bytes`: the sum of `bytes[i] * BASE^(len - 1 - i)`.
fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0u64, |h, &b| {
        h.wrapping_mul(BASE).wrapping_add(u64::from(b))
    })
}

/// The windows of a set of files, every [`STRIDE`] bytes, by hash.
struct Index<'a> {
    files: &'a [(String, Vec<u8>)],
    /// Each indexed window: the file and the offset it starts at.
    windows: HashMap<u64, Vec<(usize, usize)>>,
}

impl<'a> Index<'a> {
    fn new(files: &'a [(String, Vec<u8>)]) -> Self {
        let mut windows: HashMap<u64, Vec<(usize, usize)>> = HashMap::new();
        for (file, (_, bytes)) in files.iter().enumerate() {
            let mut at = 0;
            while at + WINDOW <= bytes.len() {
                let window = &bytes[at..at + WINDOW];
                if distinct(window) >= MIN_DISTINCT {
                    windows.entry(hash(window)).or_default().push((file, at));
                }
                at += STRIDE;
            }
        }
        Index { files, windows }
    }

    /// The longest run of [`RUN`] bytes or more that `bytes` shares with
    /// each indexed file, by the file's place in the set.
    fn shared_runs(&self, bytes: &[u8]) -> HashMap<usize, usize> {
        let mut found: HashMap<usize, usize> = HashMap::new();
        if bytes.len() < WINDOW {
            return found;
        }
        // BASE^WINDOW, to drop the byte leaving the window.
        let top = (0..WINDOW).fold(1u64, |p, _| p.wrapping_mul(BASE));
        let mut h = hash(&bytes[..WINDOW]);
        // How often each byte value occurs in the window, and how many occur.
        let mut counts = [0u32; 256];
        for &b in &bytes[..WINDOW] {
            counts[usize::from(b)] += 1;
        }
        let mut varied = counts.iter().filter(|&&c| c > 0).count();
        for at in 0..=bytes.len() - WINDOW {
            if at > 0 {
                let (old, new) = (bytes[at - 1], bytes[at + WINDOW - 1]);
                h = h
                    .wrapping_mul(BASE)
                    .wrapping_add(u64::from(new))
                    .wrapping_sub(top.wrapping_mul(u64::from(old)));
                counts[usize::from(old)] -= 1;
                varied -= usize::from(counts[usize::from(old)] == 0);
                varied += usize::from(counts[usize::from(new)] == 0);
                counts[usize::from(new)] += 1;
            }
            if varied < MIN_DISTINCT {
                continue;
            }
            let Some(hits) = self.windows.get(&h) else {
                continue;
            };
            for &(file, start) in hits {
                let other = &self.files[file].1;
                // The whole run through this window, both ways. A hash
                // collision gives a run shorter than the window.
                let back = bytes[..at]
                    .iter()
                    .rev()
                    .zip(other[..start].iter().rev())
                    .take_while(|(a, b)| a == b)
                    .count();
                let ahead = bytes[at..]
                    .iter()
                    .zip(&other[start..])
                    .take_while(|(a, b)| a == b)
                    .count();
                let run = back + ahead;
                if run >= RUN {
                    let longest = found.entry(file).or_default();
                    *longest = (*longest).max(run);
                }
            }
        }
        found
    }
}

#[test]
fn no_packaged_fixture_shares_a_long_run_with_a_left_out_file() {
    if skip::excluded() {
        return;
    }
    let root = fixtures();
    let mut all = Vec::new();
    walk(&root, &root, &mut all);
    all.sort();
    let excluded = excluded_fixtures();
    // The left-out directories are those the skip helper names, and the
    // manifest excludes each.
    for dir in skip::EXCLUDED_DIRS {
        assert!(excluded.iter().any(|e| e == dir), "{dir} is not excluded");
    }
    let is_excluded = |rel: &str| {
        excluded.iter().any(|e| {
            if e.ends_with('/') {
                rel.starts_with(e.as_str())
            } else {
                rel == e
            }
        })
    };
    let packaged: Vec<(String, Vec<u8>)> = all
        .iter()
        .filter(|(rel, _)| !is_excluded(rel))
        .map(|(rel, path)| (rel.clone(), std::fs::read(path).unwrap()))
        .collect();
    let index = Index::new(&packaged);
    // The left-out files are read one at a time and looked up.
    let mut left_out = 0;
    let mut shared = Vec::new();
    for (rel, path) in all.iter().filter(|(rel, _)| skip::under_excluded_dir(rel)) {
        left_out += 1;
        for (file, run) in index.shared_runs(&std::fs::read(path).unwrap()) {
            shared.push((packaged[file].0.clone(), rel.clone(), run));
        }
    }
    shared.sort();
    assert!(left_out > 300, "{left_out} left-out files");
    assert!(packaged.len() > 500, "{} packaged files", packaged.len());
    assert!(
        shared.is_empty(),
        "packaged fixtures share a run of {RUN} bytes or more with a left-out file:\n{}",
        shared
            .iter()
            .map(|(p, l, run)| format!("  {p} and {l}: {run} bytes"))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// The search finds a shared run of [`RUN`] bytes wherever it sits in the
/// indexed file, and not one a byte shorter.
#[test]
fn a_run_of_the_threshold_is_found_at_any_offset() {
    // Bytes of a linear congruential stream, which no other seed repeats
    // for a window.
    let noise = |seed: u64, len: usize| {
        let mut s = seed;
        (0..len)
            .map(|_| {
                s = s
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                (s >> 56) as u8
            })
            .collect::<Vec<u8>>()
    };
    let run = noise(1, RUN);
    for offset in [0, 1, STRIDE - 1, STRIDE, STRIDE + 7, 3 * STRIDE + 5] {
        for len in [RUN - 1, RUN] {
            let mut indexed = noise(2, offset);
            indexed.extend_from_slice(&run[..len]);
            indexed.extend(noise(3, 300));
            let mut scanned = noise(4, 50);
            scanned.extend_from_slice(&run[..len]);
            scanned.extend(noise(5, 50));
            let files = [(String::from("indexed"), indexed)];
            let found = Index::new(&files).shared_runs(&scanned);
            let want = if len >= RUN {
                HashMap::from([(0, len)])
            } else {
                HashMap::new()
            };
            assert_eq!(found, want, "offset {offset}, run {len}");
        }
    }
}
