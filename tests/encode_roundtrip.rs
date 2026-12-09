//! Gate part 1 of the encoder (docs/roadmap-phase5.md, "The gate"): every
//! round-trip case of the sweep decodes, through this decoder, back to its
//! source.
//!
//! A case in `ENCODED` must encode and pass; any other case must report *not
//! yet encoded*. The list only grows, like `IN_CLASS` in
//! `tests/conformance_ht.rs`. A lossless case passes when the decode equals
//! the source sample for sample. A lossy case has no bound here yet: the step
//! that encodes one adds the bound OpenJPEG's figures give.

#![cfg(feature = "encode")]

mod support;

use support::encode::{decodes_to_source, ratchet};
use support::encode_sweep::roundtrip_cases;
use support::skip;

/// The round-trip cases that encode and pass today.
const ENCODED: &[&str] = &[];

#[test]
fn roundtrip_ratchet() {
    if skip::excluded() {
        return;
    }
    let cases = roundtrip_cases();
    ratchet(
        "encoder round trip",
        &cases,
        ENCODED,
        |case, source, bytes| {
            if case.settings.lossless() {
                decodes_to_source(source, &bytes)
            } else {
                Err("a lossy round trip has no bound yet".into())
            }
        },
    );
}
