//! A repeat `IncrementalDecoder::header` call on a JP2 file whose boxes
//! before the codestream are at fault, fed into the codestream's main
//! header, allocates no more than a call on a short file does: it takes the
//! fault the first call found and walks none of the boxes again. With
//! 100000 `xml ` boxes before the `jp2c`, such a call walked them all and
//! allocated 6.3 MB, at every cut from 8 to 70 bytes past the start of the
//! `jp2c` box. The faults are a 1024-entry `pclr` with a `cmap` too short
//! for it, which the read of the palette finds once the walk has passed,
//! and a `bpcc` of the wrong length, which the walk finds.
//!
//! The bytes are counted with a counting global allocator, so this file holds
//! a single test. The shim is in `tests/support/alloc.rs`.

#[path = "support/alloc.rs"]
mod alloc;
#[path = "support/synth.rs"]
mod synth;
use alloc::ALLOCATED;
use std::sync::atomic::Ordering;

use rust_j2k::{DecodeOptions, IncrementalDecoder, read_header_with};

#[global_allocator]
static ALLOCATOR: alloc::PeakAlloc = alloc::PeakAlloc;

/// What `run` allocates in all.
fn allocated(run: impl FnOnce()) -> usize {
    let before = ALLOCATED.load(Ordering::SeqCst);
    run();
    ALLOCATED.load(Ordering::SeqCst) - before
}

#[test]
fn a_repeat_call_on_boxes_at_fault_walks_no_box_again() {
    let siz = synth::siz_body([4, 4, 0, 0, 4, 4, 0, 0], &[[7, 1, 1]]);
    let mut codestream = vec![0xFF, 0x4F];
    codestream.extend(synth::seg(0xFF51, &siz));
    codestream.extend(synth::seg(0xFF52, &synth::cod_body(1, 0, 0, 0)));
    codestream.extend(synth::seg(0xFF5C, &synth::qcd_none_body(2, &[8])));
    codestream.extend(synth::tile_part(0, 0, 1, &[], &[0]));
    codestream.extend([0xFF, 0xD9]);
    let ihdr = synth::ihdr_for(&codestream);
    let colr = synth::bx(b"colr", &synth::colr_enum(17));
    let mut pclr = 1024u16.to_be_bytes().to_vec();
    pclr.extend([3, 7, 7, 7]);
    pclr.resize(pclr.len() + 3 * 1024, 0);
    let short_cmap = [
        ihdr.clone(),
        colr.clone(),
        synth::bx(b"pclr", &pclr),
        synth::bx(b"cmap", &[0, 0, 1, 0]),
    ];
    let bpcc = [ihdr, colr, synth::bx(b"bpcc", &[7, 7])];
    let xml = synth::bx(b"xml ", b"");
    // Every shape is measured before any is checked, so a failure shows them all.
    let mut over = Vec::new();
    for (name, jp2h, between) in [
        (
            "a short cmap, 100000 xml",
            &short_cmap[..],
            vec![xml.clone(); 100_000],
        ),
        ("a short cmap, no box", &short_cmap[..], vec![]),
        ("a bpcc, 100000 xml", &bpcc[..], vec![xml; 100_000]),
    ] {
        let bytes = synth::jp2_file(jp2h, &between, &codestream, &[]);
        // Where the `jp2c` box header starts.
        let jp2c = bytes.len() - codestream.len() - 8;
        let want = format!("{:?}", read_header_with(&bytes, &DecodeOptions::default()));
        assert!(want.starts_with("Err(FileFormat("), "{name}: {want}");
        let mut most = 0;
        for cut in 8..=70 {
            let fed = &bytes[..jp2c + cut];
            let mut decoder = IncrementalDecoder::new(DecodeOptions::default()).unwrap();
            decoder.feed(fed);
            let first = format!("{:?}", decoder.header());
            // The fault is in the boxes before the codestream, so it is
            // what a read of the whole file gives.
            assert_eq!(first, want, "{name} +{cut}");
            // Each of several repeat calls, not only the second, gives the
            // same without the walk.
            for repeat in 2..=5 {
                let mut again = String::new();
                let call = allocated(|| again = format!("{:?}", decoder.header()));
                assert_eq!(again, first, "{name} +{cut} call {repeat}");
                most = most.max(call);
                if call >= 1 << 10 {
                    over.push(format!("{name} +{cut} call {repeat}: {call} bytes"));
                }
            }
        }
        eprintln!("{name}: a repeat call allocated at most {most} bytes");
    }
    assert!(
        over.is_empty(),
        "a repeat call allocated 1 KiB or more: {over:?}"
    );
}
