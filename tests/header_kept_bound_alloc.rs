//! What an `IncrementalDecoder` keeps of the header boxes before the
//! codestream stays within the bound the docs state: about 3.2 bytes for
//! each byte of them. The smallest boxes cost the most for their size, so
//! the guard uses 1M of each: 11-byte `colr` boxes (their three header
//! fields alone), misplaced at the top level after the `jp2h` and inside
//! it, 15-byte enumerated `colr` boxes, and 9-byte `bpcc` boxes. A `colr`
//! is kept once, as its entry in the metadata's list, and not also as a
//! record of the walk (5.2 bytes a byte when it was both).
//!
//! The bytes are counted with a counting global allocator, so this file holds
//! a single test. The shim is in `tests/support/alloc.rs`.

#[path = "support/alloc.rs"]
mod alloc;
#[path = "support/synth.rs"]
mod synth;
use alloc::{CURRENT, PEAK};
use std::sync::atomic::Ordering;

use rust_j2k::{DecodeOptions, IncrementalDecoder, read_header};

#[global_allocator]
static ALLOCATOR: alloc::PeakAlloc = alloc::PeakAlloc;

/// The boxes of each shape.
const N: usize = 1_000_000;

/// What `run` allocates over the bytes live before it: the most live at
/// once, and what is still live after it.
fn measure(run: impl FnOnce()) -> (usize, usize) {
    let before = CURRENT.load(Ordering::SeqCst);
    PEAK.store(before, Ordering::SeqCst);
    run();
    (
        PEAK.load(Ordering::SeqCst) - before,
        CURRENT.load(Ordering::SeqCst).saturating_sub(before),
    )
}

#[test]
fn the_header_boxes_kept_stay_within_the_stated_bound() {
    // A 4x4 gray codestream of one empty tile.
    let siz = synth::siz_body([4, 4, 0, 0, 4, 4, 0, 0], &[[7, 1, 1]]);
    let mut codestream = vec![0xFF, 0x4F];
    codestream.extend(synth::seg(0xFF51, &siz));
    codestream.extend(synth::seg(0xFF52, &synth::cod_body(1, 0, 0, 0)));
    codestream.extend(synth::seg(0xFF5C, &synth::qcd_none_body(2, &[8])));
    codestream.extend(synth::tile_part(0, 0, 1, &[], &[0]));
    codestream.extend([0xFF, 0xD9]);
    let ihdr = synth::ihdr_for(&codestream);
    // 11 bytes: `METH` 3, which no reader uses, and no more.
    let empty = synth::bx(b"colr", &[3, 0, 0]);
    // 15 bytes: enumerated sRGB.
    let srgb = synth::bx(b"colr", &synth::colr_enum(16));
    let bpcc = synth::bx(b"bpcc", &[7]);
    let inside = |item: &[u8]| {
        let mut children = vec![ihdr.clone()];
        children.extend(std::iter::repeat_n(item.to_vec(), N));
        synth::jp2_file(&children, &[], &codestream, &[])
    };
    let misplaced = |item: &[u8]| {
        synth::jp2_file(
            std::slice::from_ref(&ihdr),
            &vec![item.to_vec(); N],
            &codestream,
            &[],
        )
    };
    for (name, bytes, size) in [
        (
            "11-byte colr after the jp2h",
            misplaced(&empty),
            empty.len(),
        ),
        ("11-byte colr inside the jp2h", inside(&empty), empty.len()),
        ("15-byte colr after the jp2h", misplaced(&srgb), srgb.len()),
        ("9-byte bpcc inside the jp2h", inside(&bpcc), bpcc.len()),
    ] {
        let boxes = (N * size) as f64;
        let (peak, _) = measure(|| drop(read_header(&bytes).unwrap()));
        let mut decoder = IncrementalDecoder::new(DecodeOptions::default()).unwrap();
        decoder.feed(&bytes);
        let (first_peak, kept) = measure(|| drop(decoder.header().unwrap().unwrap()));
        eprintln!(
            "{name}: header() keeps {:.2} bytes a byte (first call peaks at {:.2}); \
             read_header peaks at {:.2}",
            kept as f64 / boxes,
            first_peak as f64 / boxes,
            peak as f64 / boxes,
        );
        assert!(
            kept as f64 / boxes <= 3.2,
            "{name}: header() keeps {kept} bytes for {boxes} bytes of boxes"
        );
    }
}
