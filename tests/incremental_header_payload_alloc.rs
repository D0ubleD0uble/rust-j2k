//! A call of `IncrementalDecoder::header` with nothing new fed since the
//! last copies no box bytes: the header it returns shares the payloads the
//! last call copied, so it allocates only its lists and the handles to
//! them.
//!
//! The file holds 1 MiB in each box the metadata reports before the
//! codestream (an ICC profile, `xml `, `uuid`, `jp2i` and `uinf`) and after
//! it, then a last `xml ` box of length 0 of 1 MiB, which `header` leaves
//! out. The bytes are counted with a counting global allocator, so this file
//! holds a single test. The shim is in `tests/support/alloc.rs`.

#[path = "support/alloc.rs"]
mod alloc;
#[path = "support/synth.rs"]
mod synth;
use alloc::{CURRENT, PEAK};
use std::sync::atomic::Ordering;

use rust_j2k::{DecodeOptions, IncrementalDecoder};

#[global_allocator]
static ALLOCATOR: alloc::PeakAlloc = alloc::PeakAlloc;

const MIB: usize = 1 << 20;

/// One box of each type the metadata reports, each of 1 MiB.
fn reported() -> Vec<Vec<u8>> {
    let ulst = synth::bx(b"ulst", &[&[0, 1][..], &[0x42; 16]].concat());
    let url = synth::bx(b"url ", &[&[0, 0, 0, 0][..], &vec![b'u'; MIB]].concat());
    vec![
        synth::bx(b"xml ", &vec![b'x'; MIB]),
        synth::bx(b"uuid", &[&[7; 16][..], &vec![b'i'; MIB]].concat()),
        synth::bx(b"jp2i", &vec![b'p'; MIB]),
        synth::bx(b"uinf", &[ulst, url].concat()),
    ]
}

fn file() -> Vec<u8> {
    let siz = synth::siz_body([4, 4, 0, 0, 4, 4, 0, 0], &[[7, 1, 1]]);
    let mut codestream = vec![0xFF, 0x4F];
    codestream.extend(synth::seg(0xFF51, &siz));
    codestream.extend(synth::seg(0xFF52, &synth::cod_body(1, 0, 0, 0)));
    codestream.extend(synth::seg(0xFF5C, &synth::qcd_none_body(2, &[8])));
    codestream.extend(synth::tile_part(0, 0, 1, &[], &[0]));
    codestream.extend([0xFF, 0xD9]);
    let mut profile = vec![0; MIB];
    profile[16..20].copy_from_slice(b"GRAY");
    let colr = synth::bx(b"colr", &synth::colr_icc(&profile));
    let mut bytes = synth::jp2_file(
        &[synth::ihdr_for(&codestream), colr],
        &reported(),
        &codestream,
        &reported(),
    );
    bytes.extend([0, 0, 0, 0]);
    bytes.extend(b"xml ");
    bytes.extend(vec![b'o'; MIB]);
    bytes
}

/// The most bytes live at once during `run` over those live before it.
fn peak_over(run: impl FnOnce()) -> usize {
    let before = CURRENT.load(Ordering::SeqCst);
    PEAK.store(before, Ordering::SeqCst);
    run();
    PEAK.load(Ordering::SeqCst) - before
}

#[test]
fn a_header_call_with_nothing_new_allocates_no_payload_bytes() {
    let bytes = file();
    let mut decoder = IncrementalDecoder::new(DecodeOptions::default()).unwrap();
    decoder.feed(&bytes);
    let mut first = None;
    let copied = peak_over(|| first = Some(decoder.header().unwrap().unwrap()));
    let jp2 = first.as_ref().unwrap().jp2.as_ref().unwrap();
    assert_eq!(jp2.xml.len(), 2, "the last box of length 0 is left out");
    let mut again = None;
    let shared = peak_over(|| again = Some(decoder.header().unwrap().unwrap()));
    eprintln!("first call {copied} bytes over, second {shared}");
    // The first call copies the nine boxes of 1 MiB once.
    assert!(copied >= 9 * MIB, "{copied}");
    // The second allocates the header's lists and its handles alone.
    assert!(shared < 4 << 10, "{shared}");
    assert_eq!(again, first);
}
