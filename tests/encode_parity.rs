//! Gate part 3 of the encoder (docs/roadmap-phase5.md, "The gate"): rate and
//! quality parity with `opj_compress` 2.5.0.
//!
//! `tests/fixtures/encode/parity.json` holds, per case, OpenJPEG's size and
//! per-layer quality at the same settings, and this encoder's once it
//! encodes the case, both decoded by `opj_decompress`. It is written by
//! `scripts/gen-encoder-parity.py`. The test checks that the snapshot covers
//! the sweep with OpenJPEG's figures for every case, encodes again, checks
//! the digest, and checks both inequalities on the committed numbers with no
//! external tool. A case in `ENCODED` must encode and pass; any other case
//! must report *not yet encoded* and have no figures of ours.

#![cfg(feature = "encode")]

mod support;

use std::collections::BTreeMap;

use support::encode::{ParityRow, dump, load_snapshot, ratchet, rows_cover};
use support::encode_sweep::{opj_ratio, parity_cases, snapshots, target_bytes};
use support::jp2::sha256_hex;
use support::skip;

/// The parity cases that meet the size and quality gate today.
const ENCODED: &[&str] = &[];

/// PSNR may fall short of OpenJPEG's by this much in any one case.
const PSNR_SLACK_DB: f64 = 0.1;

/// The codestream may fall short of its target by this fraction.
const SIZE_FLOOR: f64 = 0.98;

#[test]
fn parity_ratchet() {
    if skip::excluded() {
        return;
    }
    let cases = parity_cases();
    let snapshot = load_snapshot::<ParityRow>("parity.json");
    assert_eq!(snapshot.openjpeg, "2.5.0", "parity.json's OpenJPEG");
    let ids: Vec<String> = snapshot.rows.iter().map(|r| r.case.clone()).collect();
    rows_cover("parity.json", &ids, &cases);
    for row in &snapshot.rows {
        let opj = &row.opj;
        let layers = row.target_bytes.len();
        assert!(layers > 0, "{}: no target", row.case);
        assert!(
            opj.bytes > 0
                && !opj.args.is_empty()
                && opj.psnr.len() == layers
                && opj.mse.len() == layers
                && opj.pae.len() == layers,
            "{}: OpenJPEG's figures are incomplete",
            row.case
        );
        assert_eq!(
            row.ours.is_some(),
            ENCODED.contains(&row.case.as_str()),
            "{}: parity.json has our figures iff it is in ENCODED; rerun the script",
            row.case
        );
    }
    let rows: BTreeMap<&str, &ParityRow> =
        snapshot.rows.iter().map(|r| (r.case.as_str(), r)).collect();
    let mut gaps = Vec::new();
    ratchet("encoder parity", &cases, ENCODED, |case, image, bytes| {
        let row = rows[case.id().as_str()];
        let ours = row
            .ours
            .as_ref()
            .ok_or("no figures of ours in parity.json")?;
        if ours.sha256.as_deref() != Some(sha256_hex(&bytes).as_str()) {
            return Err("the codestream changed: rerun gen-encoder-parity.py".into());
        }
        let targets = target_bytes(image, &case.settings.rate).ok_or("no target")?;
        if targets != row.target_bytes {
            return Err("the targets changed: rerun gen-encoder-parity.py".into());
        }
        // Until the layers are measured one by one, the whole codestream is
        // held against the last target.
        let last = targets[targets.len() - 1];
        let size = bytes.len() as f64;
        if size > last || size < SIZE_FLOOR * last {
            return Err(format!("{size} bytes against a target of {last}"));
        }
        for (layer, (ours, opj)) in ours.psnr.iter().zip(&row.opj.psnr).enumerate() {
            let ours = ours.unwrap_or(f64::INFINITY);
            let opj = opj.unwrap_or(f64::INFINITY);
            if ours < opj - PSNR_SLACK_DB {
                return Err(format!(
                    "layer {layer}: PSNR {ours} dB against OpenJPEG's {opj}"
                ));
            }
            if ours.is_finite() && opj.is_finite() {
                gaps.push(ours - opj);
            }
        }
        Ok(())
    });
    if !gaps.is_empty() {
        let mean = gaps.iter().sum::<f64>() / gaps.len() as f64;
        assert!(mean >= 0.0, "the mean PSNR gap to OpenJPEG is {mean} dB");
    }
}

/// The ratio handed to `opj_compress` asks it for the same bytes as the
/// target: `-r 20` on an 8-bit 768×512 RGB image aims at 58982 bytes
/// (docs/roadmap-phase5.md, "Rate and quality at given settings").
#[test]
fn opj_ratio_matches_openjpeg() {
    use rust_j2k::{Component, Image};
    let rgb = Image::new(
        768,
        512,
        (0..3)
            .map(|_| Component::new(768, 512, 8, false, 1, 1, vec![0; 768 * 512]))
            .collect(),
    );
    let target = target_bytes(&rgb, &support::encode_sweep::Rate::Ratio(vec![20.0])).unwrap();
    assert_eq!(target, vec![58982.4]);
    assert!((opj_ratio(&rgb, target[0]) - 20.0).abs() < 1e-9);
}

/// The snapshots sit in a directory `Cargo.toml` leaves out of the package,
/// so no new fixture ships.
#[test]
fn snapshots_stay_out_of_the_package() {
    let manifest = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
        .expect("read Cargo.toml");
    assert!(manifest.contains("\"tests/fixtures/encode/\","));
    assert!(skip::EXCLUDED_DIRS.contains(&"encode/"));
    assert!(snapshots().ends_with("tests/fixtures/encode"));
}

/// Write the parity cases for `scripts/gen-encoder-parity.py`.
#[test]
#[ignore = "run by scripts/gen-encoder-parity.py"]
fn dump_parity_cases() {
    dump(&parity_cases());
}
