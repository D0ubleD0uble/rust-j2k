//! The first `rreq` box is read once, into the metadata the header keeps.
//!
//! The box holds the most features its counts allow, `NSF` = `NVF` = 65535,
//! with masks of no bytes (`ML` 0), so it is 1.18 MB of entries of 2 and
//! 16 bytes: the shape that costs the most for each byte of it. A one-shot
//! `read_header` builds the box once, after a first pass that builds
//! nothing of it, and keeps that one copy; a call of
//! `IncrementalDecoder::header` with nothing new fed shares the copy the
//! last call made.
//!
//! The bytes are counted with a counting global allocator, so this file holds
//! a single test. The shim is in `tests/support/alloc.rs`.

#[path = "support/alloc.rs"]
mod alloc;
#[path = "support/synth.rs"]
mod synth;
use alloc::{ALLOCATED, CURRENT, PEAK};
use std::sync::atomic::Ordering;

use rust_j2k::{DecodeOptions, IncrementalDecoder, read_header};

#[global_allocator]
static ALLOCATOR: alloc::PeakAlloc = alloc::PeakAlloc;

/// An `rreq` payload with masks of no bytes, 65535 standard features and
/// 65535 vendor features.
fn rreq_payload() -> Vec<u8> {
    let mut payload = vec![0];
    payload.extend(u16::MAX.to_be_bytes());
    for feature in 0..u16::MAX {
        payload.extend(feature.to_be_bytes());
    }
    payload.extend(u16::MAX.to_be_bytes());
    for feature in 0..u16::MAX {
        payload.extend([feature as u8; 16]);
    }
    payload
}

/// A gray JP2 file with the `rreq` before the codestream.
fn file(rreq: &[u8]) -> Vec<u8> {
    let siz = synth::siz_body([4, 4, 0, 0, 4, 4, 0, 0], &[[7, 1, 1]]);
    let mut codestream = vec![0xFF, 0x4F];
    codestream.extend(synth::seg(0xFF51, &siz));
    codestream.extend(synth::seg(0xFF52, &synth::cod_body(1, 0, 0, 0)));
    codestream.extend(synth::seg(0xFF5C, &synth::qcd_none_body(2, &[8])));
    codestream.extend(synth::tile_part(0, 0, 1, &[], &[0]));
    codestream.extend([0xFF, 0xD9]);
    synth::jp2_file(
        &[
            synth::ihdr_for(&codestream),
            synth::bx(b"colr", &synth::colr_enum(17)),
        ],
        &[synth::bx(b"rreq", rreq)],
        &codestream,
        &[],
    )
}

/// What `run` allocates over the bytes live before it: the most live at
/// once, all it allocated, and what is still live after it.
fn measure(run: impl FnOnce()) -> (usize, usize, usize) {
    let before = CURRENT.load(Ordering::SeqCst);
    let allocated = ALLOCATED.load(Ordering::SeqCst);
    PEAK.store(before, Ordering::SeqCst);
    run();
    (
        PEAK.load(Ordering::SeqCst) - before,
        ALLOCATED.load(Ordering::SeqCst) - allocated,
        CURRENT.load(Ordering::SeqCst).saturating_sub(before),
    )
}

#[test]
fn the_first_rreq_is_read_once_and_shared() {
    let rreq = rreq_payload();
    let bytes = file(&rreq);
    let size = rreq.len() + 8;
    let per_byte = |n: usize| n as f64 / size as f64;

    // One-shot: one copy is built and held, and the pass before it builds
    // nothing. An entry is 32 bytes for a standard feature of 2 and 40 for
    // a vendor feature of 16, so 4.0 bytes for each byte of the box.
    let mut header = None;
    let (peak, allocated, held) = measure(|| header = Some(read_header(&bytes).unwrap()));
    let jp2 = header.as_ref().unwrap().jp2.as_ref().unwrap();
    let got = jp2.reader_requirements.as_ref().expect("an rreq");
    assert_eq!(got.standard_features.len(), 65535);
    assert_eq!(got.vendor_features.len(), 65535);
    eprintln!(
        "read_header of a {size}-byte rreq: peak {:.2}, allocated {:.2}, held {:.2} bytes a byte",
        per_byte(peak),
        per_byte(allocated),
        per_byte(held)
    );
    assert!(per_byte(held) < 4.2, "held {held}");
    assert!(per_byte(peak) < 4.4, "peak {peak}");
    // A list builds each block of entries in a `Vec` and copies it into
    // the block, so it allocates twice what it holds; a first pass that
    // built the box as well would take it to about 16.
    assert!(per_byte(allocated) < 8.6, "allocated {allocated}");
    drop(header);

    // Incremental: the first call reads the box, and a call with nothing
    // new fed shares it, entries and all.
    let mut decoder = IncrementalDecoder::new(DecodeOptions::default()).unwrap();
    decoder.feed(&bytes);
    let mut first = None;
    let (copied, _, _) = measure(|| first = Some(decoder.header().unwrap().unwrap()));
    let mut again = None;
    let (shared, allocated, _) = measure(|| again = Some(decoder.header().unwrap().unwrap()));
    eprintln!("header: first call {copied} bytes over, second {shared}, {allocated} in all");
    assert!(per_byte(copied) < 4.4, "first call {copied}");
    assert!(allocated < 4 << 10, "second call allocated {allocated}");
    let entries = |header: &Option<rust_j2k::Header>| {
        let rreq = header.as_ref().unwrap().jp2.as_ref().unwrap();
        let rreq = rreq.reader_requirements.as_ref().unwrap();
        (
            core::ptr::from_ref(&rreq.standard_features[0]),
            core::ptr::from_ref(&rreq.vendor_features[65534]),
        )
    };
    assert_eq!(entries(&again), entries(&first));
    assert_eq!(again, first);

    // A second `rreq`, fed after the codestream once the first is kept, is
    // not read at all: the call allocates as one with nothing new does.
    let second = [
        ((rreq.len() + 8) as u32).to_be_bytes().to_vec(),
        b"rreq".to_vec(),
        rreq.clone(),
    ]
    .concat();
    decoder.feed(&second);
    let mut later = None;
    let (_, allocated, _) = measure(|| later = Some(decoder.header().unwrap().unwrap()));
    eprintln!("header: after a second rreq, {allocated} bytes in all");
    assert!(allocated < 4 << 10, "a second rreq allocated {allocated}");
    assert_eq!(entries(&later), entries(&first));
}
