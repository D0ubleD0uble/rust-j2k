//! The encoder harness: the one call into the encoder, the `ENCODED`
//! ratchet, the snapshot schema, and the dump the snapshot scripts read.
//!
//! [`encode`] is the only place the harness reaches the encoder. Until the
//! encoder exists it returns [`Outcome::NotYetEncoded`] for every case. A
//! step that makes some cases encode changes its body only: it turns the
//! case's [`Settings`] into the library's options, calls the encoder, and
//! still returns `NotYetEncoded` for any setting the encoder does not have
//! yet. The cases, their ids, the snapshots and the grading stay as they are,
//! and the step adds the ids it encodes to the test's `ENCODED` list.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use rust_j2k::{Component, Image};
use serde::{Deserialize, Serialize};

use super::encode_sweep::{
    Case, Settings, opj_compress_args, parity_eligible, snapshots, target_bytes,
};
use super::plane_hash;

/// What the encoder did with one case.
#[derive(Debug)]
pub enum Outcome {
    /// The encoder cannot encode this case yet. Only a case outside
    /// `ENCODED` may say so.
    NotYetEncoded,
    /// The codestream the encoder wrote.
    Encoded(Vec<u8>),
    /// The encoder refused the case with an error.
    Refused(rust_j2k::Error),
}

/// Encode `image` under `settings`. No case encodes yet.
pub fn encode(image: &Image, settings: &Settings) -> Outcome {
    let _ = (image, settings);
    Outcome::NotYetEncoded
}

/// What one graded case came to.
#[derive(Debug)]
pub enum Grade {
    /// It encoded and met its gate.
    Passed,
    /// It reported not yet encoded.
    NotYetEncoded,
    /// It encoded and missed its gate, or was refused, or reported not yet
    /// encoded while it is in `ENCODED`.
    Failed(String),
}

/// Encode every case, grade each one that encodes with `grade`, and hold the
/// ratchet: a case in `encoded` must encode and pass, a case outside it must
/// report not yet encoded, and every id in `encoded` must be a case. Prints
/// the tally, which names the case count.
pub fn ratchet(
    title: &str,
    cases: &[Case],
    encoded: &[&str],
    mut grade: impl FnMut(&Case, &Image, Vec<u8>) -> Result<(), String>,
) {
    let ids: Vec<String> = cases.iter().map(Case::id).collect();
    let unique: BTreeSet<&str> = ids.iter().map(String::as_str).collect();
    assert_eq!(unique.len(), ids.len(), "{title}: case ids repeat");
    let listed: BTreeSet<&str> = encoded.iter().copied().collect();
    assert_eq!(
        listed.len(),
        encoded.len(),
        "{title}: ENCODED repeats an id"
    );
    let stale: Vec<&str> = listed.difference(&unique).copied().collect();
    assert!(
        stale.is_empty(),
        "{title}: ENCODED names no case: {stale:?}"
    );

    let mut failures = Vec::new();
    let mut passed = 0;
    for_each_source(cases, |case, image| {
        let id = case.id();
        let want = listed.contains(id.as_str());
        let result = match encode(image, &case.settings) {
            Outcome::NotYetEncoded if want => {
                Grade::Failed("in ENCODED, but reported not yet encoded".into())
            }
            Outcome::NotYetEncoded => Grade::NotYetEncoded,
            Outcome::Refused(e) => Grade::Failed(format!("refused: {e}")),
            Outcome::Encoded(_) if !want => {
                Grade::Failed("encoded, but not in ENCODED: add it to the list".into())
            }
            Outcome::Encoded(bytes) => match grade(case, image, bytes) {
                Ok(()) => Grade::Passed,
                Err(why) => Grade::Failed(why),
            },
        };
        match result {
            Grade::Passed => passed += 1,
            Grade::NotYetEncoded => {}
            Grade::Failed(why) => failures.push(format!("  {id}: {why}")),
        }
    });
    eprintln!(
        "{title}: {} cases, {passed} encoded and passing, {} not yet encoded, {} failed",
        cases.len(),
        cases.len() - passed - failures.len(),
        failures.len()
    );
    assert!(
        failures.is_empty(),
        "{title}: {} cases failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// Run `f` on every case with its input loaded, loading each input once.
pub fn for_each_source(cases: &[Case], mut f: impl FnMut(&Case, &Image)) {
    let mut by_input: BTreeMap<String, Vec<&Case>> = BTreeMap::new();
    for case in cases {
        by_input.entry(case.input.id()).or_default().push(case);
    }
    for group in by_input.values() {
        let image = group[0].input.load();
        for case in group {
            f(case, &image);
        }
    }
}

/// `encoded` decoded by this decoder equals `source`, sample for sample.
pub fn decodes_to_source(source: &Image, encoded: &[u8]) -> Result<(), String> {
    let decoded = rust_j2k::decode(encoded).map_err(|e| format!("decode: {e}"))?;
    if (decoded.width, decoded.height) != (source.width, source.height) {
        return Err(format!(
            "decoded {}x{}, source {}x{}",
            decoded.width, decoded.height, source.width, source.height
        ));
    }
    if decoded.components.len() != source.components.len() {
        return Err(format!(
            "decoded {} components, source {}",
            decoded.components.len(),
            source.components.len()
        ));
    }
    for (index, (got, want)) in decoded
        .components
        .iter()
        .zip(&source.components)
        .enumerate()
    {
        if geometry(got) != geometry(want) {
            return Err(format!(
                "component {index}: decoded {:?}, source {:?}",
                geometry(got),
                geometry(want)
            ));
        }
        if let Some(at) = got
            .samples
            .iter()
            .zip(&want.samples)
            .position(|(a, b)| a != b)
        {
            return Err(format!(
                "component {index}: sample {at} is {}, the source has {}",
                got.samples[at], want.samples[at]
            ));
        }
    }
    Ok(())
}

fn geometry(c: &Component) -> (u32, u32, u8, bool, u8, u8) {
    (
        c.width,
        c.height,
        c.bit_depth,
        c.signed,
        c.x_sampling,
        c.y_sampling,
    )
}

/// A snapshot file in `tests/fixtures/encode/`: the tool and command that
/// wrote it and one row per case.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot<R> {
    pub openjpeg: String,
    pub command: String,
    pub rows: Vec<R>,
}

/// One row of `parity.json`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParityRow {
    pub case: String,
    /// Each layer's target in bytes, as the encoder defines it.
    pub target_bytes: Vec<f64>,
    /// What `opj_compress` wrote, decoded by `opj_decompress`.
    pub opj: Measured,
    /// The same for this encoder's output; `None` until it encodes the case.
    pub ours: Option<Measured>,
}

/// One encoder's figures for one parity case.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Measured {
    /// The `opj_compress` arguments; empty for this encoder.
    #[serde(default)]
    pub args: Vec<String>,
    /// The SHA-256 of the codestream; this encoder's only.
    #[serde(default)]
    pub sha256: Option<String>,
    /// The whole codestream.
    pub bytes: u64,
    /// Per layer, decoding that many layers with `opj_decompress -l`: the
    /// PSNR in dB over every sample against the peak `2^depth − 1`, `None`
    /// where the decode is exact.
    pub psnr: Vec<Option<f64>>,
    /// Per layer, the mean squared error over every sample.
    pub mse: Vec<f64>,
    /// Per layer, the peak absolute error.
    pub pae: Vec<u64>,
}

/// One row of `crossdecode.json`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrossdecodeRow {
    pub case: String,
    /// `None` until this encoder encodes the case.
    pub ours: Option<Crossdecoded>,
}

/// This encoder's output for one case and `opj_decompress`'s decode of it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Crossdecoded {
    /// The SHA-256 of our codestream.
    pub sha256: String,
    /// `plane_hash` of each component `opj_decompress` decoded.
    pub opj_planes: Vec<String>,
    /// The peak absolute error of `opj_decompress`'s decode against the
    /// source.
    pub opj_pae: u64,
}

/// Load `tests/fixtures/encode/<name>`.
pub fn load_snapshot<R: for<'de> Deserialize<'de>>(name: &str) -> Snapshot<R> {
    let path = snapshots().join(name);
    let text =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("parse {}: {e}", path.display()))
}

/// The snapshot rows are the cases, in order, each once.
pub fn rows_cover(name: &str, rows: &[String], cases: &[Case]) {
    let ids: Vec<String> = cases.iter().map(Case::id).collect();
    if rows != ids {
        let rows: BTreeSet<&String> = rows.iter().collect();
        let ids: BTreeSet<&String> = ids.iter().collect();
        panic!(
            "{name} does not match the sweep; rerun its script.\n  rows with no case: {:?}\n  cases with no row: {:?}",
            rows.difference(&ids).collect::<Vec<_>>(),
            ids.difference(&rows).collect::<Vec<_>>()
        );
    }
}

/// The environment variable that names the dump directory.
pub const DUMP_VAR: &str = "RUST_J2K_ENCODE_DUMP";

/// One case as `scripts/gen-encoder-*.py` read it.
#[derive(Serialize)]
struct DumpCase {
    case: String,
    input: String,
    lossless: bool,
    width: u32,
    height: u32,
    components: Vec<DumpComponent>,
    /// The `opj_compress` input: the samples in OpenJPEG's big-endian raw
    /// format, and its `-F` value. Only for an input `opj_compress` reads
    /// exactly that way (see `parity_eligible`).
    raw: Option<String>,
    raw_format: Option<String>,
    opj_args: Vec<String>,
    target_bytes: Option<Vec<f64>>,
    /// This encoder's codestream, when it encodes the case.
    ours: Option<String>,
}

#[derive(Serialize)]
struct DumpComponent {
    width: u32,
    height: u32,
    x_sampling: u8,
    y_sampling: u8,
    depth: u8,
    signed: bool,
    plane_sha256: String,
    pgx: String,
}

/// Write every case of `cases` under the directory `DUMP_VAR` names: each
/// input once, as one PGX per component (and a raw file where `opj_compress`
/// can read one), this encoder's output for each case it encodes, and
/// `manifest.json`. Panics when the variable is unset.
pub fn dump(cases: &[Case]) {
    let dir = std::env::var_os(DUMP_VAR)
        .unwrap_or_else(|| panic!("set {DUMP_VAR} to the directory to dump into"));
    let dir = Path::new(&dir);
    std::fs::create_dir_all(dir.join("inputs")).expect("create inputs/");
    std::fs::create_dir_all(dir.join("ours")).expect("create ours/");
    let mut rows = Vec::new();
    let mut written = BTreeSet::new();
    for_each_source(cases, |case, image| {
        let input = case.input.id();
        let raw_ok = parity_eligible(image);
        if written.insert(input.clone()) {
            for (k, c) in image.components.iter().enumerate() {
                std::fs::write(dir.join(format!("inputs/{input}.{k}.pgx")), pgx(c))
                    .expect("write pgx");
            }
            if raw_ok {
                std::fs::write(dir.join(format!("inputs/{input}.raw")), raw(image))
                    .expect("write raw");
            }
        }
        let id = case.id();
        let ours = match encode(image, &case.settings) {
            Outcome::Encoded(bytes) => {
                let rel = format!("ours/{}.j2k", file_name(&id));
                std::fs::write(dir.join(&rel), bytes).expect("write ours");
                Some(rel)
            }
            Outcome::NotYetEncoded | Outcome::Refused(_) => None,
        };
        rows.push((
            id.clone(),
            DumpCase {
                case: id,
                input: input.clone(),
                lossless: case.settings.lossless(),
                width: image.width,
                height: image.height,
                components: image
                    .components
                    .iter()
                    .enumerate()
                    .map(|(k, c)| DumpComponent {
                        width: c.width,
                        height: c.height,
                        x_sampling: c.x_sampling,
                        y_sampling: c.y_sampling,
                        depth: c.bit_depth,
                        signed: c.signed,
                        plane_sha256: plane_hash(c),
                        pgx: format!("inputs/{input}.{k}.pgx"),
                    })
                    .collect(),
                raw: raw_ok.then(|| format!("inputs/{input}.raw")),
                raw_format: raw_ok.then(|| raw_format(image)),
                opj_args: opj_compress_args(image, &case.settings),
                target_bytes: target_bytes(image, &case.settings.rate),
                ours,
            },
        ));
    });
    // Back in sweep order: for_each_source groups by input.
    let order: BTreeMap<String, usize> =
        cases.iter().enumerate().map(|(i, c)| (c.id(), i)).collect();
    rows.sort_by_key(|(id, _)| order[id]);
    let rows: Vec<DumpCase> = rows.into_iter().map(|(_, row)| row).collect();
    let json = serde_json::to_string_pretty(&serde_json::json!({ "cases": rows }))
        .expect("serialize manifest");
    std::fs::write(dir.join("manifest.json"), json).expect("write manifest");
    eprintln!("dumped {} cases to {}", cases.len(), dir.display());
}

/// A case id as a file name: the characters a file system may refuse become
/// `_`.
fn file_name(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "-_.=".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// One component as PGX, the way `opj_decompress` writes it: 1, 2 or 4
/// big-endian bytes a sample by depth, two's complement when signed.
pub fn pgx(c: &Component) -> Vec<u8> {
    let sign = if c.signed { '-' } else { '+' };
    let mut out = format!("PG ML {sign} {} {} {}\n", c.bit_depth, c.width, c.height).into_bytes();
    for &s in &c.samples {
        match c.bit_depth {
            0..=8 => out.push(s as u8),
            9..=16 => out.extend_from_slice(&(s as u16).to_be_bytes()),
            _ => out.extend_from_slice(&s.to_be_bytes()),
        }
    }
    out
}

/// The components one after another, at 1 byte a sample to 8 bits and 2
/// big-endian bytes to 16, as `opj_compress -F` reads a `.raw` file.
fn raw(image: &Image) -> Vec<u8> {
    let mut out = Vec::new();
    for c in &image.components {
        for &s in &c.samples {
            if c.bit_depth <= 8 {
                out.push(s as u8);
            } else {
                out.extend_from_slice(&(s as u16).to_be_bytes());
            }
        }
    }
    out
}

/// The `opj_compress -F` value for [`raw`].
fn raw_format(image: &Image) -> String {
    let first = &image.components[0];
    let sampling = vec!["1x1"; image.components.len()].join(":");
    format!(
        "{},{},{},{},{}@{sampling}",
        image.width,
        image.height,
        image.components.len(),
        first.bit_depth,
        if first.signed { 's' } else { 'u' }
    )
}
