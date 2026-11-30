//! A repeat `IncrementalDecoder::header` call on a JP2 file fed up to its
//! `jp2c` box header, with fewer than the 2 bytes of the codestream's `SOC`
//! after it, allocates no more than a call on a short file does: it walks
//! and records the boxes before the codestream again for none of them. With
//! 100000 misplaced `colr` boxes or 100000 `xml ` boxes before the `jp2c`,
//! such a call allocated 4.9 to 6.3 MB.
//!
//! The bytes are counted with a counting global allocator, so this file holds
//! a single test. The shim is in `tests/support/alloc.rs`.

#[path = "support/alloc.rs"]
mod alloc;
#[path = "support/synth.rs"]
mod synth;
use alloc::ALLOCATED;
use std::sync::atomic::Ordering;

use rust_j2k::{DecodeOptions, IncrementalDecoder};

#[global_allocator]
static ALLOCATOR: alloc::PeakAlloc = alloc::PeakAlloc;

/// What `run` allocates in all.
fn allocated(run: impl FnOnce()) -> usize {
    let before = ALLOCATED.load(Ordering::SeqCst);
    run();
    ALLOCATED.load(Ordering::SeqCst) - before
}

#[test]
fn a_repeat_call_before_the_codestream_starts_walks_no_box_again() {
    let siz = synth::siz_body([4, 4, 0, 0, 4, 4, 0, 0], &[[7, 1, 1]]);
    let mut codestream = vec![0xFF, 0x4F];
    codestream.extend(synth::seg(0xFF51, &siz));
    codestream.extend(synth::seg(0xFF52, &synth::cod_body(1, 0, 0, 0)));
    codestream.extend(synth::seg(0xFF5C, &synth::qcd_none_body(2, &[8])));
    codestream.extend(synth::tile_part(0, 0, 1, &[], &[0]));
    codestream.extend([0xFF, 0xD9]);
    let ihdr = synth::ihdr_for(&codestream);
    let colr = synth::bx(b"colr", &[3, 0, 0]);
    let xml = synth::bx(b"xml ", b"");
    // Every shape is measured before any is checked, so a failure shows them all.
    let mut over = Vec::new();
    for (name, between) in [
        ("100000 misplaced colr", vec![colr; 100_000]),
        ("100000 xml before the jp2c", vec![xml; 100_000]),
        ("no box", vec![]),
    ] {
        let bytes = synth::jp2_file(std::slice::from_ref(&ihdr), &between, &codestream, &[]);
        // Where the `jp2c` box header starts.
        let jp2c = bytes.len() - codestream.len() - 8;
        for cut in [8, 9] {
            let fed = &bytes[..jp2c + cut];
            let mut decoder = IncrementalDecoder::new(DecodeOptions::default()).unwrap();
            decoder.feed(fed);
            let first = format!("{:?}", decoder.header());
            assert_eq!(first, "Ok(None)", "{name} +{cut}");
            // Each of several repeat calls, not only the second, gives the
            // same without the walk.
            for repeat in 2..=5 {
                let mut again = String::new();
                let call = allocated(|| again = format!("{:?}", decoder.header()));
                eprintln!("{name}, cut at +{cut}: call {repeat} allocated {call} bytes");
                assert_eq!(again, first, "{name} +{cut} call {repeat}");
                if call >= 1 << 10 {
                    over.push(format!("{name} +{cut} call {repeat}: {call} bytes"));
                }
            }
            // A fresh decoder gives the same.
            let mut fresh = IncrementalDecoder::new(DecodeOptions::default()).unwrap();
            fresh.feed(fed);
            assert_eq!(format!("{:?}", fresh.header()), first, "{name} +{cut}");
        }
    }
    assert!(
        over.is_empty(),
        "a repeat call allocated 1 KiB or more: {over:?}"
    );
}
