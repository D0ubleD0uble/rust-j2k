//! Gate part 2 of the encoder (docs/roadmap-phase5.md, "The gate"):
//! OpenJPEG 2.5.0 decodes this encoder's output.
//!
//! The cases are the round-trip cases. `tests/fixtures/encode/crossdecode.json`
//! holds, per case, the digest of our codestream and of `opj_decompress`'s
//! decode of it, written by `scripts/gen-encoder-crossdecode.py`. The test
//! encodes again and checks the digest, so a changed encoder fails until the
//! snapshot is rerun, then checks the decode against the source with no
//! external tool. A case in `ENCODED` must encode and pass; any other case
//! must report *not yet encoded* and have no figures in the snapshot.

#![cfg(feature = "encode")]

mod support;

use std::collections::BTreeMap;

use support::encode::{CrossdecodeRow, dump, load_snapshot, ratchet, rows_cover};
use support::encode_sweep::roundtrip_cases;
use support::jp2::sha256_hex;
use support::{plane_hash, skip};

/// The cases whose output OpenJPEG decodes within the gate today.
const ENCODED: &[&str] = &[];

#[test]
fn crossdecode_ratchet() {
    if skip::excluded() {
        return;
    }
    let cases = roundtrip_cases();
    let snapshot = load_snapshot::<CrossdecodeRow>("crossdecode.json");
    assert_eq!(snapshot.openjpeg, "2.5.0", "crossdecode.json's OpenJPEG");
    let ids: Vec<String> = snapshot.rows.iter().map(|r| r.case.clone()).collect();
    rows_cover("crossdecode.json", &ids, &cases);
    for row in &snapshot.rows {
        assert_eq!(
            row.ours.is_some(),
            ENCODED.contains(&row.case.as_str()),
            "{}: crossdecode.json has figures for it iff it is in ENCODED; rerun the script",
            row.case
        );
    }
    let rows: BTreeMap<&str, &CrossdecodeRow> =
        snapshot.rows.iter().map(|r| (r.case.as_str(), r)).collect();
    ratchet(
        "encoder cross-decode",
        &cases,
        ENCODED,
        |case, source, bytes| {
            let ours = rows[case.id().as_str()]
                .ours
                .as_ref()
                .ok_or("no figures in crossdecode.json")?;
            if sha256_hex(&bytes) != ours.sha256 {
                return Err("the codestream changed: rerun gen-encoder-crossdecode.py".into());
            }
            if !case.settings.lossless() {
                return Err("a lossy cross-decode has no bound yet".into());
            }
            let want: Vec<String> = source.components.iter().map(plane_hash).collect();
            if ours.opj_planes != want || ours.opj_pae != 0 {
                return Err(format!(
                    "opj_decompress does not decode it to the source (PAE {})",
                    ours.opj_pae
                ));
            }
            Ok(())
        },
    );
}

/// Write the round-trip cases for `scripts/gen-encoder-crossdecode.py`.
#[test]
#[ignore = "run by scripts/gen-encoder-crossdecode.py"]
fn dump_crossdecode_cases() {
    dump(&roundtrip_cases());
}
