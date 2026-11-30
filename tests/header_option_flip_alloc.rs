//! A call that the options refuse keeps what an `IncrementalDecoder` built
//! of the boxes before the codestream, as other options can lift the
//! refusal: a passing call after it allocates no more than a repeat passing
//! call does. With 100000 `xml ` boxes before the `jp2c`, a passing call
//! after a refusal that let go of them built them again, 28.0 MB a pair of
//! calls where a repeat pair takes 16.8 MB. The refusals are a tile past the
//! grid and a reduction of 30 levels.
//!
//! The bytes are counted with a counting global allocator, so this file holds
//! a single test. The shim is in `tests/support/alloc.rs`.

#[path = "support/alloc.rs"]
mod alloc;
#[path = "support/synth.rs"]
mod synth;
use alloc::ALLOCATED;
use std::sync::atomic::Ordering;

use rust_j2k::{DecodeOptions, IncrementalDecoder, Region};

#[global_allocator]
static ALLOCATOR: alloc::PeakAlloc = alloc::PeakAlloc;

/// What `decoder.header()` allocates, and whether it passed.
fn call(decoder: &mut IncrementalDecoder) -> (usize, bool) {
    let before = ALLOCATED.load(Ordering::SeqCst);
    let passed = matches!(decoder.header(), Ok(Some(_)));
    (ALLOCATED.load(Ordering::SeqCst) - before, passed)
}

#[test]
fn a_passing_call_after_a_refusal_of_the_options_builds_no_list_again() {
    let siz = synth::siz_body([4, 4, 0, 0, 4, 4, 0, 0], &[[7, 1, 1]]);
    let mut codestream = vec![0xFF, 0x4F];
    codestream.extend(synth::seg(0xFF51, &siz));
    codestream.extend(synth::seg(0xFF52, &synth::cod_body(1, 0, 0, 0)));
    codestream.extend(synth::seg(0xFF5C, &synth::qcd_none_body(2, &[8])));
    codestream.extend(synth::tile_part(0, 0, 1, &[], &[0]));
    codestream.extend([0xFF, 0xD9]);
    let header = [
        synth::ihdr_for(&codestream),
        synth::bx(b"colr", &synth::colr_enum(17)),
    ];
    let xml = vec![synth::bx(b"xml ", b"<a>text</a>"); 100_000];
    let bytes = synth::jp2_file(&header, &xml, &codestream, &[]);
    let mut decoder = IncrementalDecoder::new(DecodeOptions::default()).unwrap();
    decoder.feed(&bytes);
    assert!(call(&mut decoder).1, "the file passes");
    let (repeat, passed) = call(&mut decoder);
    assert!(passed);
    eprintln!("a repeat passing call allocated {repeat} bytes");
    for round in 0..3 {
        for (name, refuse) in [("a tile past the grid", 0), ("a reduction of 30", 1)] {
            if refuse == 0 {
                decoder.set_region(Region::Tile(1000)).unwrap();
            } else {
                decoder.set_resolution_reduction(30).unwrap();
            }
            let (_, passed) = call(&mut decoder);
            assert!(!passed, "{name} is refused");
            decoder.set_region(Region::Whole).unwrap();
            decoder.set_resolution_reduction(0).unwrap();
            let (allocated, passed) = call(&mut decoder);
            assert!(passed, "{name}, round {round}: the call passes again");
            eprintln!("after {name}, round {round}: {allocated} bytes");
            // A few hundred bytes of slack over the repeat call.
            assert!(
                allocated <= repeat + 1024,
                "after {name}, round {round}: {allocated} bytes, against {repeat}"
            );
        }
    }
}
