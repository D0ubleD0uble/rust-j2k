//! `IncrementalDecoder::header` keeps nothing of the whole `colr` boxes
//! after the codestream once it has read them.
//!
//! The walk of the boxes after the codestream lists the boxes the check of
//! them reads, as it steps over them, and the check takes that list with
//! its room and reads it once. The walk must not keep the list's room: a
//! million 15-byte `colr` boxes, fed at once, would leave about 25 MB held
//! after the call.
//!
//! The bytes are counted with a counting global allocator, so this file
//! holds a single test: a second one running in parallel would count into
//! the same totals. The shim is in `tests/support/alloc.rs`.

#[path = "support/alloc.rs"]
mod alloc;
#[path = "support/synth.rs"]
mod synth;
use alloc::CURRENT;
use std::sync::atomic::Ordering;

use rust_j2k::{DecodeOptions, IncrementalDecoder};

#[global_allocator]
static ALLOCATOR: alloc::PeakAlloc = alloc::PeakAlloc;

const BOXES: usize = 1 << 20;

/// A gray JP2 file of one 4 x 4 component, then `BOXES` enumerated `colr`
/// boxes of 15 bytes after the codestream.
fn file() -> Vec<u8> {
    let siz = synth::siz_body([4, 4, 0, 0, 4, 4, 0, 0], &[[7, 1, 1]]);
    let mut codestream = vec![0xFF, 0x4F];
    codestream.extend(synth::seg(0xFF51, &siz));
    codestream.extend(synth::seg(0xFF52, &synth::cod_body(1, 0, 0, 0)));
    codestream.extend(synth::seg(0xFF5C, &synth::qcd_none_body(2, &[8])));
    codestream.extend(synth::tile_part(0, 0, 1, &[], &[0]));
    codestream.extend([0xFF, 0xD9]);
    let colr = synth::bx(b"colr", &synth::colr_enum(17));
    let mut bytes = synth::jp2_file(&[synth::ihdr_for(&codestream)], &[], &codestream, &[]);
    bytes.extend(colr.repeat(BOXES));
    bytes
}

#[test]
fn a_header_call_keeps_nothing_of_the_colr_boxes_after_the_codestream() {
    let bytes = file();
    let mut decoder = IncrementalDecoder::new(DecodeOptions::default()).unwrap();
    decoder.feed(&bytes);
    let before = CURRENT.load(Ordering::SeqCst);
    let header = decoder.header().expect("the file reads");
    assert!(header.is_some());
    drop(header);
    let held = CURRENT.load(Ordering::SeqCst).saturating_sub(before);
    println!("held after the call: {held} bytes, for {BOXES} boxes");
    assert!(
        held < 64 << 10,
        "the call left {held} bytes held for {BOXES} `colr` boxes"
    );
}
