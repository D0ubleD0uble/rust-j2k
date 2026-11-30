//! An `IncrementalDecoder` fed a whole JP2 file whose palette, `cmap` or
//! `cdef` is at fault keeps only a small, fixed amount after `header()`
//! gives the fault, however many boxes the metadata would report before the
//! codestream. The lists of those boxes are built only once the palette,
//! `cmap` and `cdef` pass, so a file at fault there keeps none of them. With
//! a `cmap` too short for its palette and 100000 19-byte `xml ` boxes before
//! the `jp2c`, the decoder kept 2.48 MB when the lists were built as soon as
//! the walk found the `jp2c` box.
//!
//! The bytes are counted with a counting global allocator, so this file holds
//! a single test. The shim is in `tests/support/alloc.rs`.

#[path = "support/alloc.rs"]
mod alloc;
#[path = "support/synth.rs"]
mod synth;
use alloc::CURRENT;
use std::sync::atomic::Ordering;

use rust_j2k::{DecodeOptions, IncrementalDecoder, read_header_with};

#[global_allocator]
static ALLOCATOR: alloc::PeakAlloc = alloc::PeakAlloc;

#[test]
fn a_decoder_at_a_layout_fault_keeps_no_list_of_the_boxes_before_the_codestream() {
    let siz = synth::siz_body([4, 4, 0, 0, 4, 4, 0, 0], &[[7, 1, 1]]);
    let mut codestream = vec![0xFF, 0x4F];
    codestream.extend(synth::seg(0xFF51, &siz));
    codestream.extend(synth::seg(0xFF52, &synth::cod_body(1, 0, 0, 0)));
    codestream.extend(synth::seg(0xFF5C, &synth::qcd_none_body(2, &[8])));
    codestream.extend(synth::tile_part(0, 0, 1, &[], &[0]));
    codestream.extend([0xFF, 0xD9]);
    let mut pclr = 1024u16.to_be_bytes().to_vec();
    pclr.extend([3, 7, 7, 7]);
    pclr.resize(pclr.len() + 3 * 1024, 0);
    let jp2h = [
        synth::ihdr_for(&codestream),
        synth::bx(b"colr", &synth::colr_enum(17)),
        synth::bx(b"pclr", &pclr),
        synth::bx(b"cmap", &[0, 0, 1, 0]),
    ];
    let mut kept = Vec::new();
    for (name, between) in [
        ("no box", vec![]),
        (
            "100000 xml",
            vec![synth::bx(b"xml ", b"<a>text</a>"); 100_000],
        ),
    ] {
        let bytes = synth::jp2_file(&jp2h, &between, &codestream, &[]);
        let want = format!("{:?}", read_header_with(&bytes, &DecodeOptions::default()));
        assert!(want.starts_with("Err(FileFormat("), "{name}: {want}");
        let mut decoder = IncrementalDecoder::new(DecodeOptions::default()).unwrap();
        decoder.feed(&bytes);
        // What the decoder holds past the bytes fed.
        let fed = CURRENT.load(Ordering::SeqCst);
        for call in 1..=3 {
            let got = format!("{:?}", decoder.header());
            assert_eq!(got, want, "{name} call {call}");
            let held = CURRENT.load(Ordering::SeqCst).saturating_sub(fed);
            eprintln!("{name}, call {call}: the decoder keeps {held} bytes more");
            kept.push((name, call, held));
        }
    }
    // As much as a decoder at such a fault keeps on a file with no box
    // before the codestream, with room for the error messages.
    let over: Vec<_> = kept.iter().filter(|(_, _, held)| *held > 4 << 10).collect();
    assert!(over.is_empty(), "the decoder kept 4 KiB or more: {over:?}");
}
