//! An `IncrementalDecoder` fed a whole JP2 file at fault keeps only a small,
//! fixed amount after `header()` gives the fault, however many boxes the
//! metadata would report before the codestream, and a repeat call
//! allocates little. The lists of those boxes are built once the palette,
//! `cmap` and `cdef` pass, and let go of when a call ends in a final error
//! before it reaches the metadata. With 100000 19-byte `xml ` boxes before
//! the `jp2c`, the decoder kept 2.48 MB after such a fault when the lists
//! were built as soon as the walk found the `jp2c` box, or kept after a
//! later fault. The faults are a `cmap` too short for its palette, a `SIZ`
//! with no component, a `colr` of 2 bytes after the codestream, and a
//! `jp2h` after the codestream whose `bpcc` is of the wrong length.
//!
//! The bytes are counted with a counting global allocator, so this file holds
//! a single test. The shim is in `tests/support/alloc.rs`.

#[path = "support/alloc.rs"]
mod alloc;
#[path = "support/synth.rs"]
mod synth;
use alloc::{ALLOCATED, CURRENT};
use std::sync::atomic::Ordering;

use rust_j2k::{DecodeOptions, IncrementalDecoder, read_header_with};

#[global_allocator]
static ALLOCATOR: alloc::PeakAlloc = alloc::PeakAlloc;

/// A codestream of one 4 x 4 tile with `components`.
fn codestream(components: &[[u8; 3]]) -> Vec<u8> {
    let siz = synth::siz_body([4, 4, 0, 0, 4, 4, 0, 0], components);
    let mut codestream = vec![0xFF, 0x4F];
    codestream.extend(synth::seg(0xFF51, &siz));
    codestream.extend(synth::seg(0xFF52, &synth::cod_body(1, 0, 0, 0)));
    codestream.extend(synth::seg(0xFF5C, &synth::qcd_none_body(2, &[8])));
    codestream.extend(synth::tile_part(0, 0, 1, &[], &[0]));
    codestream.extend([0xFF, 0xD9]);
    codestream
}

#[test]
fn a_decoder_at_a_final_fault_keeps_no_list_of_the_boxes_before_the_codestream() {
    let good = codestream(&[[7, 1, 1]]);
    let no_component = codestream(&[]);
    let ihdr = synth::ihdr_for(&good);
    let colr = synth::bx(b"colr", &synth::colr_enum(17));
    let header = [ihdr.clone(), colr.clone()];
    let mut pclr = 1024u16.to_be_bytes().to_vec();
    pclr.extend([3, 7, 7, 7]);
    pclr.resize(pclr.len() + 3 * 1024, 0);
    let short_cmap = [
        ihdr.clone(),
        colr,
        synth::bx(b"pclr", &pclr),
        synth::bx(b"cmap", &[0, 0, 1, 0]),
    ];
    let xml = vec![synth::bx(b"xml ", b"<a>text</a>"); 100_000];
    let short_colr = [synth::bx(b"colr", &[1, 0])];
    let bad_bpcc = [synth::bx(
        b"jp2h",
        &[ihdr.clone(), synth::bx(b"bpcc", &[7, 7])].concat(),
    )];
    // A palette that passes: its 1024 entries are read again by a call that
    // lets go of what it read, and kept with the boxes' layout.
    let palette = [
        ihdr,
        synth::bx(b"colr", &synth::colr_enum(16)),
        synth::bx(b"pclr", &pclr),
        synth::bx(b"cmap", &[0, 0, 1, 0, 0, 0, 1, 1, 0, 0, 1, 2]),
    ];
    // The name, the boxes, whether the boxes after the codestream are fed
    // apart, after a call on the bytes before them, and the room the
    // decoder may keep past 4 KiB: the palette, 12 KiB.
    type Shape<'s> = (
        &'s str,
        &'s [Vec<u8>],
        &'s [Vec<u8>],
        &'s [u8],
        &'s [Vec<u8>],
        bool,
        usize,
    );
    let shapes: [Shape<'_>; 8] = [
        (
            "a short cmap, no box",
            &short_cmap,
            &[],
            &good,
            &[],
            false,
            0,
        ),
        (
            "a short cmap, 100000 xml",
            &short_cmap,
            &xml,
            &good,
            &[],
            false,
            0,
        ),
        (
            "a SIZ of no component, 100000 xml",
            &header,
            &xml,
            &no_component,
            &[],
            false,
            0,
        ),
        (
            "a palette, a SIZ of no component",
            &palette,
            &xml,
            &no_component,
            &[],
            false,
            16 << 10,
        ),
        (
            "a 2-byte colr after the codestream",
            &header,
            &xml,
            &good,
            &short_colr,
            false,
            0,
        ),
        (
            "a 2-byte colr after the codestream, fed apart",
            &header,
            &xml,
            &good,
            &short_colr,
            true,
            0,
        ),
        (
            "a bad bpcc after the codestream",
            &header,
            &xml,
            &good,
            &bad_bpcc,
            false,
            0,
        ),
        (
            "a bad bpcc after the codestream, fed apart",
            &header,
            &xml,
            &good,
            &bad_bpcc,
            true,
            0,
        ),
    ];
    let mut over = Vec::new();
    for (name, jp2h, between, codestream, trailing, apart, room) in shapes {
        let bytes = synth::jp2_file(jp2h, between, codestream, trailing);
        let start = ALLOCATED.load(Ordering::SeqCst);
        let want = format!("{:?}", read_header_with(&bytes, &DecodeOptions::default()));
        let one_shot = ALLOCATED.load(Ordering::SeqCst) - start;
        eprintln!("{name}: a one-shot read allocated {one_shot} bytes");
        // A one-shot read keeps no list for later, so one that fails before
        // the metadata builds none: 6.3 MB with the 100000 `xml ` boxes, which
        // the walk records, and 11.2 MB when it built the lists too.
        if one_shot > 8 << 20 {
            over.push(format!(
                "{name}: a one-shot read allocated {one_shot} bytes"
            ));
        }
        assert!(
            want.starts_with("Err(") && !want.starts_with("Err(Incomplete"),
            "{name}: {want}"
        );
        let mut decoder = IncrementalDecoder::new(DecodeOptions::default()).unwrap();
        // What the decoder holds past the bytes fed.
        let fed = if apart {
            // A call that passes on the file up to the end of the codestream
            // builds the lists, and the fault comes with the boxes after it.
            let tail = trailing.concat().len();
            decoder.feed(&bytes[..bytes.len() - tail]);
            let fed = CURRENT.load(Ordering::SeqCst);
            let first = format!("{:?}", decoder.header());
            assert!(first.starts_with("Ok(Some("), "{name}: {first}");
            let before = CURRENT.load(Ordering::SeqCst);
            decoder.feed(&bytes[bytes.len() - tail..]);
            fed + (CURRENT.load(Ordering::SeqCst) - before)
        } else {
            decoder.feed(&bytes);
            CURRENT.load(Ordering::SeqCst)
        };
        // Measured before anything is printed or listed, as the test
        // harness keeps what is printed on the heap.
        let mut calls = [(0, 0); 4];
        for (call, measured) in calls.iter_mut().enumerate() {
            let start = ALLOCATED.load(Ordering::SeqCst);
            let got = format!("{:?}", decoder.header());
            let allocated = ALLOCATED.load(Ordering::SeqCst) - start;
            assert_eq!(got, want, "{name} call {}", call + 1);
            drop(got);
            *measured = (
                CURRENT.load(Ordering::SeqCst).saturating_sub(fed),
                allocated,
            );
        }
        for (call, (held, allocated)) in (1..).zip(calls) {
            eprintln!("{name}, call {call}: keeps {held} bytes, allocated {allocated}");
            if held > (4 << 10) + room {
                over.push(format!("{name} call {call}: keeps {held} bytes"));
            }
            // A repeat call gives the fault without the walk.
            if call > 1 && allocated >= 1 << 10 {
                over.push(format!("{name} call {call}: allocated {allocated} bytes"));
            }
        }
    }
    assert!(
        over.is_empty(),
        "kept 4 KiB or more, or allocated too much: {over:?}"
    );
}
