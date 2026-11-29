//! A call of `IncrementalDecoder::header` allocates for the boxes after the
//! codestream fed since the last call, not for those before: the lists of
//! the metadata share the entries an earlier call read, so a call with
//! nothing new fed, or with a few boxes more, allocates a small constant
//! whatever the boxes so far, while an earlier header is still held.
//!
//! The file holds 2^17 `xml ` boxes of 1 byte after the codestream. The
//! bytes are counted with a counting global allocator, so this file holds a
//! single test. The shim is in `tests/support/alloc.rs`.

#[path = "support/alloc.rs"]
mod alloc;
#[path = "support/synth.rs"]
mod synth;
use alloc::{CURRENT, PEAK};
use std::sync::atomic::Ordering;

use rust_j2k::{DecodeOptions, IncrementalDecoder};

#[global_allocator]
static ALLOCATOR: alloc::PeakAlloc = alloc::PeakAlloc;

const BOXES: usize = 1 << 17;

/// A JP2 file of an 8-bit 4x4 gray image, without boxes after its
/// codestream.
fn head() -> Vec<u8> {
    let siz = synth::siz_body([4, 4, 0, 0, 4, 4, 0, 0], &[[7, 1, 1]]);
    let mut codestream = vec![0xFF, 0x4F];
    codestream.extend(synth::seg(0xFF51, &siz));
    codestream.extend(synth::seg(0xFF52, &synth::cod_body(1, 0, 0, 0)));
    codestream.extend(synth::seg(0xFF5C, &synth::qcd_none_body(2, &[8])));
    codestream.extend(synth::tile_part(0, 0, 1, &[], &[0]));
    codestream.extend([0xFF, 0xD9]);
    let colr = synth::bx(b"colr", &synth::colr_enum(17));
    synth::jp2_file(&[synth::ihdr_for(&codestream), colr], &[], &codestream, &[])
}

/// The most bytes live at once during `run` over those live before it.
fn peak_over(run: impl FnOnce()) -> usize {
    let before = CURRENT.load(Ordering::SeqCst);
    PEAK.store(before, Ordering::SeqCst);
    run();
    PEAK.load(Ordering::SeqCst) - before
}

#[test]
fn a_header_call_allocates_for_the_new_boxes_alone() {
    let one = synth::bx(b"xml ", b"x");
    let mut decoder = IncrementalDecoder::new(DecodeOptions::default()).unwrap();
    decoder.feed(&head());
    decoder.feed(&one.repeat(BOXES));
    let mut first = None;
    let built = peak_over(|| first = Some(decoder.header().unwrap().unwrap()));
    assert_eq!(
        first.as_ref().unwrap().jp2.as_ref().unwrap().xml.len(),
        BOXES
    );
    // The first call reads every box: 24 bytes of entry and its byte.
    assert!(built > 24 * BOXES, "{built}");

    let mut again = None;
    let shared = peak_over(|| again = Some(decoder.header().unwrap().unwrap()));
    assert_eq!(again, first);

    // A few boxes more, with both headers still held.
    decoder.feed(&one.repeat(3));
    let mut more = None;
    let grown = peak_over(|| more = Some(decoder.header().unwrap().unwrap()));
    let xml = &more.as_ref().unwrap().jp2.as_ref().unwrap().xml;
    assert_eq!(xml.len(), BOXES + 3);
    assert_eq!(&xml[BOXES + 2].payload[..], b"x");
    eprintln!("first call {built} bytes over, again {shared}, 3 boxes more {grown}");
    // Neither depends on the boxes before: a list rebuilt for them would
    // take more than 3 MB.
    assert!(shared < 4 << 10, "{shared}");
    assert!(grown < 16 << 10, "{grown}");
    drop((first, again, more));
}
