//! No packaged fixture copies a file the package leaves out.
//!
//! Runs the search of `tests/support/provenance.rs` on every file under
//! `tests/fixtures/` that the package holds: the directory minus the
//! `exclude` entries of `Cargo.toml`, read from the manifest, so `cargo
//! package` need not run. It fails where a packaged file holds a whole
//! left-out file, or shares a run of `provenance::RUN` bytes or more with
//! one, and names each pair. Where the left-out directories are absent (the
//! package) it skips. What the search can and cannot see is in that module.

#[path = "support/provenance.rs"]
mod provenance;
#[path = "support/skip.rs"]
mod skip;

use std::collections::HashMap;

use provenance::{DEFAULT, Hit, RUN, STRIDE, shared};

#[test]
fn no_packaged_fixture_copies_a_left_out_file() {
    if skip::excluded() {
        return;
    }
    let packaged = provenance::packaged_fixtures();
    let restricted = provenance::restricted_files();
    assert!(
        restricted.len() > 300,
        "{} left-out files",
        restricted.len()
    );
    assert!(packaged.len() > 500, "{} packaged files", packaged.len());
    let hits = provenance::restricted_runs(
        packaged
            .into_iter()
            .map(|(rel, path)| (rel, std::fs::read(path).unwrap())),
    );
    assert!(
        hits.is_empty(),
        "packaged fixtures copy left-out files:\n{}",
        hits.iter()
            .map(|hit| format!("  {hit}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// Bytes of a linear congruential stream, which no other seed repeats for a
/// window.
fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut s = seed;
    (0..len)
        .map(|_| {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (s >> 56) as u8
        })
        .collect()
}

/// The runs found between one candidate and one left-out file, by length.
fn runs(candidate: Vec<u8>, restricted: Vec<u8>) -> HashMap<usize, bool> {
    shared(
        &[(String::from("candidate"), candidate)],
        [(String::from("restricted"), restricted)],
        DEFAULT,
    )
    .into_iter()
    .map(|Hit { run, whole, .. }| (run, whole))
    .collect()
}

/// A shared run of `RUN` bytes is found wherever it sits in the candidate,
/// and one a byte shorter is not.
#[test]
fn a_run_of_the_threshold_is_found_at_any_offset() {
    let run = noise(1, RUN);
    for offset in [0, 1, STRIDE - 1, STRIDE, STRIDE + 7, 3 * STRIDE + 5] {
        for len in [RUN - 1, RUN] {
            let mut candidate = noise(2, offset);
            candidate.extend_from_slice(&run[..len]);
            candidate.extend(noise(3, 300));
            let mut restricted = noise(4, 50);
            restricted.extend_from_slice(&run[..len]);
            restricted.extend(noise(5, 50));
            let want = if len >= RUN {
                HashMap::from([(len, false)])
            } else {
                HashMap::new()
            };
            assert_eq!(
                runs(candidate, restricted),
                want,
                "offset {offset}, run {len}"
            );
        }
    }
}

/// A whole left-out file of few byte values, which no window compares, is
/// found in a candidate at any offset; the same bytes less one are not.
#[test]
fn a_whole_copy_of_a_flat_file_is_found() {
    let flat: Vec<u8> = (0..4096).map(|i| [0x10, 0x11, 0x12][i % 7 / 3]).collect();
    for offset in [0, 43, 97] {
        let mut candidate = noise(6, offset);
        candidate.extend_from_slice(&flat);
        candidate.extend(noise(7, 300));
        assert_eq!(
            runs(candidate.clone(), flat.clone()),
            HashMap::from([(flat.len(), true)]),
            "offset {offset}"
        );
        // The last byte differs: not a whole copy.
        let at = offset + flat.len() - 1;
        candidate[at] ^= 1;
        assert_eq!(
            runs(candidate, flat.clone()),
            HashMap::new(),
            "offset {offset}"
        );
    }
}
