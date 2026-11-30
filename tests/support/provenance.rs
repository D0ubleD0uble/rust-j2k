//! Finding bytes copied from a file the package leaves out.
//!
//! The files under `tests/fixtures/conformance/`, `jp2_real/`, `openjph/` and
//! `bench/` are left out of the package: the conformance files are licensed
//! for conformance testing only, and the others are third-party or large. A
//! file made from one of them (a fuzz find seeded from the conformance set,
//! say) would ship its bytes. [`restricted_runs`] finds, for a set of
//! candidate files, each left-out file they copy from, in two ways:
//!
//! - **Whole copies.** A candidate that holds a whole left-out file of
//!   [`COPY_MIN`] bytes or more, at any offset, whatever its bytes. It is
//!   looked up by the file's window of the most byte values and matched by
//!   a 64-bit hash of the whole file, then confirmed byte for byte against
//!   the left-out file read again (a hash alone can collide). A file of one
//!   byte value throughout has no anchor: it would match inside any run of
//!   that value, padding in first-party files, so a whole copy of it is not
//!   looked for.
//! - **Shared runs.** A candidate that shares a run of [`RUN`] bytes or more
//!   with a left-out file. Runs are found through windows of [`WINDOW`]
//!   bytes, and a window of fewer than [`MIN_DISTINCT`] byte values is not
//!   compared: first-party files share long runs of one or a few values with
//!   left-out ones (zero samples, packet padding, flat image rows), up to 5139
//!   bytes today. Among the runs found through windows of enough values, the
//!   longest a packaged fixture shares today is 174 bytes, JSON text in
//!   `icc/profiles.json` and `conformance/jp2/icc_variants.json`, so a
//!   [`RUN`] of 256 sits 82 bytes above it. A floor of 4 values would let a
//!   478-byte run of PGX samples through, which is why it is 8.
//!
//! Measured on the left-out files: a whole copy of each one of 256 bytes to
//! 120 KB, at offsets 0, 43 and 97, is found. Of 1600 random 256-byte slices
//! of the HT codestreams under `conformance/ht/`, copied into noise, 12 are
//! missed; of 1480 slices each of 1024 and 2048 bytes, none are.
//!
//! What it cannot see: part of a left-out file, under its whole, whose
//! windows at the indexed offsets each hold fewer than [`MIN_DISTINCT`]
//! values (a run of a flat image, a sparse header, an HT codestream's long
//! runs of few values); a copy cut into pieces under [`RUN`] bytes; and a
//! copy of a left-out file under [`COPY_MIN`] bytes. A fuzz mutation of a
//! coded file keeps runs of thousands of bytes, far past these.
//!
//! `tests/packaged_fixture_provenance.rs` runs it on the packaged fixtures.
//! The test that includes this file includes `support/skip.rs` as `skip` too.

#![allow(dead_code)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::skip;

/// The shortest shared run that counts.
pub const RUN: usize = 256;

/// The window hashed on both sides. Windows of the candidates are indexed
/// every [`STRIDE`] bytes, so a shared run of [`RUN`] bytes holds
/// `(RUN - WINDOW + 1) / STRIDE` indexed windows whole (15), of which one
/// with enough byte values is enough. Every window of a left-out file is
/// looked up.
pub const WINDOW: usize = 16;
pub const STRIDE: usize = 16;

/// The fewest byte values a window must hold to be compared.
pub const MIN_DISTINCT: usize = 8;

/// The smallest left-out file whose whole copy counts.
pub const COPY_MIN: usize = 64;

/// The window of a left-out file a whole copy is looked up by.
const ANCHOR: usize = 32;

/// The base of the polynomial rolling hash, odd, mod 2^64.
const BASE: u64 = 0x100_0000_01b3;

/// A candidate that copies from a left-out file.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Hit {
    /// The candidate's name.
    pub candidate: String,
    /// The left-out file, relative to `tests/fixtures/`.
    pub restricted: String,
    /// The longest run the two share, or the left-out file's length where
    /// the candidate holds it whole.
    pub run: usize,
    /// Whether the candidate holds the whole left-out file.
    pub whole: bool,
}

impl std::fmt::Display for Hit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.whole {
            write!(
                f,
                "{} holds all of {} ({} bytes)",
                self.candidate, self.restricted, self.run
            )
        } else {
            write!(
                f,
                "{} and {}: a run of {} bytes",
                self.candidate, self.restricted, self.run
            )
        }
    }
}

/// How the search runs: [`DEFAULT`] in the tests, others to measure it.
#[derive(Clone, Copy, Debug)]
pub struct Params {
    pub run: usize,
    pub window: usize,
    pub stride: usize,
    pub min_distinct: usize,
    pub copy_min: usize,
}

pub const DEFAULT: Params = Params {
    run: RUN,
    window: WINDOW,
    stride: STRIDE,
    min_distinct: MIN_DISTINCT,
    copy_min: COPY_MIN,
};

pub fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// Every file under `dir`, as `(path relative to root, path)`.
pub fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, PathBuf)>) {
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
pub fn excluded_fixtures() -> Vec<String> {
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
                "{entry}: a glob, which this reading does not match"
            );
            out.push(rel.to_string());
        }
    }
    out
}

/// The left-out files: those under [`skip::EXCLUDED_DIRS`], each of which
/// `Cargo.toml` excludes, as `(path relative to tests/fixtures, path)`.
pub fn restricted_files() -> Vec<(String, PathBuf)> {
    let excluded = excluded_fixtures();
    for dir in skip::EXCLUDED_DIRS {
        assert!(excluded.iter().any(|e| e == dir), "{dir} is not excluded");
    }
    let root = fixtures();
    let mut out = Vec::new();
    for dir in skip::EXCLUDED_DIRS {
        walk(&root.join(dir), &root, &mut out);
    }
    out.sort();
    out
}

/// The files under `tests/fixtures/` the package holds: all of them but the
/// `exclude` entries of `Cargo.toml`.
pub fn packaged_fixtures() -> Vec<(String, PathBuf)> {
    let excluded = excluded_fixtures();
    let root = fixtures();
    let mut all = Vec::new();
    walk(&root, &root, &mut all);
    all.retain(|(rel, _)| {
        !excluded.iter().any(|e| {
            if e.ends_with('/') {
                rel.starts_with(e.as_str())
            } else {
                rel == e
            }
        })
    });
    all.sort();
    all
}

/// Each copy `candidates` make of a left-out file ([`restricted_files`]),
/// sorted. Each candidate is `(name, bytes)`.
pub fn restricted_runs(candidates: impl IntoIterator<Item = (String, Vec<u8>)>) -> Vec<Hit> {
    let candidates: Vec<_> = candidates.into_iter().collect();
    let files = restricted_files();
    let paths: HashMap<String, PathBuf> = files.iter().cloned().collect();
    let restricted = files
        .into_iter()
        .map(|(rel, path)| (rel, std::fs::read(path).unwrap()));
    shared_with(&candidates, restricted, DEFAULT, &|rel| {
        std::fs::read(&paths[rel]).unwrap()
    })
}

/// [`shared_with`] with the left-out files held in memory, for tests.
pub fn shared(
    candidates: &[(String, Vec<u8>)],
    restricted: impl IntoIterator<Item = (String, Vec<u8>)>,
    params: Params,
) -> Vec<Hit> {
    let held: HashMap<String, Vec<u8>> = restricted.into_iter().collect();
    shared_with(
        candidates,
        held.iter().map(|(n, b)| (n.clone(), b.clone())),
        params,
        &|name| held[name].clone(),
    )
}

/// [`restricted_runs`] against the files `restricted` gives, read one at a
/// time, under `params`. `reread` gives a left-out file's bytes again, to
/// confirm a whole copy the hashes found.
pub fn shared_with(
    candidates: &[(String, Vec<u8>)],
    restricted: impl IntoIterator<Item = (String, Vec<u8>)>,
    params: Params,
    reread: &dyn Fn(&str) -> Vec<u8>,
) -> Vec<Hit> {
    let index = Index::new(candidates, params);
    let mut anchors = Anchors::default();
    let mut hits = Vec::new();
    for (name, bytes) in restricted {
        for (file, run) in index.shared_runs(&bytes) {
            hits.push(Hit {
                candidate: candidates[file].0.clone(),
                restricted: name.clone(),
                run,
                whole: false,
            });
        }
        anchors.add(name, &bytes, params.copy_min);
    }
    for (name, bytes) in candidates {
        for (restricted, len, start) in anchors.held_in(bytes) {
            // The hashes found it; the bytes confirm it. Hits are rare.
            if bytes[start..start + len] != reread(&restricted)[..] {
                continue;
            }
            hits.push(Hit {
                candidate: name.clone(),
                restricted,
                run: len,
                whole: true,
            });
        }
    }
    hits.sort();
    hits.dedup();
    hits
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

fn power(n: usize) -> u64 {
    (0..n).fold(1u64, |p, _| p.wrapping_mul(BASE))
}

/// The hash of every `width`-byte window of `bytes` in turn, with how many
/// byte values it holds: `f(offset, hash, distinct)`.
fn each_window(bytes: &[u8], width: usize, mut f: impl FnMut(usize, u64, usize)) {
    if bytes.len() < width {
        return;
    }
    // BASE^width, to drop the byte leaving the window.
    let top = power(width);
    let mut h = hash(&bytes[..width]);
    let mut counts = [0u32; 256];
    for &b in &bytes[..width] {
        counts[usize::from(b)] += 1;
    }
    let mut varied = counts.iter().filter(|&&c| c > 0).count();
    for at in 0..=bytes.len() - width {
        if at > 0 {
            let (old, new) = (bytes[at - 1], bytes[at + width - 1]);
            h = h
                .wrapping_mul(BASE)
                .wrapping_add(u64::from(new))
                .wrapping_sub(top.wrapping_mul(u64::from(old)));
            counts[usize::from(old)] -= 1;
            varied -= usize::from(counts[usize::from(old)] == 0);
            varied += usize::from(counts[usize::from(new)] == 0);
            counts[usize::from(new)] += 1;
        }
        f(at, h, varied);
    }
}

/// The windows of the candidates, every `stride` bytes, by hash.
struct Index<'a> {
    files: &'a [(String, Vec<u8>)],
    params: Params,
    /// Each indexed window: the file and the offset it starts at.
    windows: HashMap<u64, Vec<(usize, usize)>>,
}

impl<'a> Index<'a> {
    fn new(files: &'a [(String, Vec<u8>)], params: Params) -> Self {
        let mut windows: HashMap<u64, Vec<(usize, usize)>> = HashMap::new();
        for (file, (_, bytes)) in files.iter().enumerate() {
            let mut at = 0;
            while at + params.window <= bytes.len() {
                let window = &bytes[at..at + params.window];
                if distinct(window) >= params.min_distinct {
                    windows.entry(hash(window)).or_default().push((file, at));
                }
                at += params.stride;
            }
        }
        Index {
            files,
            params,
            windows,
        }
    }

    /// The longest run of `params.run` bytes or more that `bytes` shares
    /// with each candidate, by the candidate's place in the set.
    fn shared_runs(&self, bytes: &[u8]) -> HashMap<usize, usize> {
        let mut found: HashMap<usize, usize> = HashMap::new();
        // The end of the last run found with each candidate, as (offset in
        // `bytes`, offset in the candidate), so a run is measured once.
        let mut seen: HashMap<usize, (usize, isize)> = HashMap::new();
        each_window(bytes, self.params.window, |at, h, varied| {
            if varied < self.params.min_distinct {
                return;
            }
            let Some(hits) = self.windows.get(&h) else {
                return;
            };
            for &(file, start) in hits {
                let shift = start as isize - at as isize;
                if seen
                    .get(&file)
                    .is_some_and(|&(end, s)| s == shift && at < end)
                {
                    continue;
                }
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
                seen.insert(file, (at + ahead, shift));
                let run = back + ahead;
                if run >= self.params.run {
                    let longest = found.entry(file).or_default();
                    *longest = (*longest).max(run);
                }
            }
        });
        found
    }
}

/// One window of each left-out file, the one of the most byte values, to
/// find a whole copy of the file by.
#[derive(Default)]
struct Anchors {
    /// By the window's hash: the file's name, its length, the window's
    /// offset in it, and the hash of the whole file.
    by_hash: HashMap<u64, Vec<(String, usize, usize, u64)>>,
}

impl Anchors {
    fn add(&mut self, name: String, bytes: &[u8], copy_min: usize) {
        if bytes.len() < copy_min.max(ANCHOR) {
            return;
        }
        let mut best = (0, 0, 0u64);
        each_window(bytes, ANCHOR, |at, h, varied| {
            if varied > best.0 {
                best = (varied, at, h);
            }
        });
        let (varied, at, h) = best;
        // A file of one value throughout: no anchor (see the module doc).
        if varied < 2 {
            return;
        }
        self.by_hash
            .entry(h)
            .or_default()
            .push((name, bytes.len(), at, hash(bytes)));
    }

    /// The left-out files `bytes` may hold whole, with their lengths and
    /// where they start: the hashes agree, which a collision can do.
    fn held_in(&self, bytes: &[u8]) -> Vec<(String, usize, usize)> {
        let mut out = Vec::new();
        if self.by_hash.is_empty() || bytes.len() < ANCHOR {
            return out;
        }
        // Prefix hashes, so the hash of any slice is two lookups.
        let mut prefix = Vec::with_capacity(bytes.len() + 1);
        prefix.push(0u64);
        for &b in bytes {
            let last = *prefix.last().unwrap();
            prefix.push(last.wrapping_mul(BASE).wrapping_add(u64::from(b)));
        }
        let mut powers: HashMap<usize, u64> = HashMap::new();
        each_window(bytes, ANCHOR, |at, h, _| {
            let Some(files) = self.by_hash.get(&h) else {
                return;
            };
            for (name, len, offset, whole) in files {
                let Some(start) = at.checked_sub(*offset) else {
                    continue;
                };
                let end = start + len;
                if end > bytes.len() {
                    continue;
                }
                let p = *powers.entry(*len).or_insert_with(|| power(*len));
                let slice = prefix[end].wrapping_sub(prefix[start].wrapping_mul(p));
                if slice == *whole && !out.iter().any(|(n, _, s)| n == name && *s == start) {
                    out.push((name.clone(), *len, start));
                }
            }
        });
        out
    }
}
