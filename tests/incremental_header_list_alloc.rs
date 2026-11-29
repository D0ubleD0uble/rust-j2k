//! A call of `IncrementalDecoder::header` allocates for the boxes after the
//! codestream fed since the last call, not for those before: the lists of
//! the metadata share the entries an earlier call read, so a call with
//! nothing new fed, or with a few boxes more, allocates a small constant
//! whatever the boxes so far, while an earlier header is still held.
//!
//! The files hold 2^17 `xml ` boxes of 1 byte after the codestream, and
//! 2^17 + 4 * 64 + 63 boxes of each type the metadata reports (`xml `,
//! `uuid`, `jp2i` and `uinf`), so each list has a tail of 63 entries past
//! its full blocks. The 4 blocks past 2^11 keep the 3 boxes more from
//! filling the list's table, whose doubling would cost a pointer a block.
//! The bytes are counted with a counting global allocator, so this file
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

/// The most bytes live at once during `run` over those live before it, and
/// the bytes still live after it over those before.
fn peak_over(run: impl FnOnce()) -> (usize, usize) {
    let before = CURRENT.load(Ordering::SeqCst);
    PEAK.store(before, Ordering::SeqCst);
    run();
    let after = CURRENT.load(Ordering::SeqCst);
    (
        PEAK.load(Ordering::SeqCst) - before,
        after.saturating_sub(before),
    )
}

/// A well-formed `uinf` of one UUID and a URL of one byte.
fn uinf() -> Vec<u8> {
    let ulst = synth::bx(b"ulst", &[&[0, 1][..], &[0x42; 16]].concat());
    let url = synth::bx(b"url ", &[0, 0, 0, 0, b'x', 0]);
    synth::bx(b"uinf", &[ulst, url].concat())
}

/// The lengths of the four lists of a header.
fn lens(header: &rust_j2k::Header) -> [usize; 4] {
    let jp2 = header.jp2.as_ref().unwrap();
    [
        jp2.xml.len(),
        jp2.uuid.len(),
        jp2.ipr.len(),
        jp2.uuid_info.len(),
    ]
}

/// Feed the head and `count` of each box of `kinds`, then call `header`:
/// once, again with nothing new, and again after 3 more of each, with the
/// earlier headers held. Each list of `kinds` holds `count` entries.
fn check(kinds: &[Vec<u8>], count: usize, expect: impl Fn(usize) -> [usize; 4]) {
    let group = kinds.concat();
    let mut decoder = IncrementalDecoder::new(DecodeOptions::default()).unwrap();
    decoder.feed(&head());
    decoder.feed(&group.repeat(count));
    let mut first = None;
    let (built, _) = peak_over(|| first = Some(decoder.header().unwrap().unwrap()));
    assert_eq!(lens(first.as_ref().unwrap()), expect(count));
    // The first call reads every box: 24 bytes of entry at least.
    assert!(built > 24 * count * kinds.len(), "{built}");

    let mut again = None;
    let (shared, held) = peak_over(|| again = Some(decoder.header().unwrap().unwrap()));
    assert_eq!(again, first);

    decoder.feed(&group.repeat(3));
    let mut more = None;
    let (grown, _) = peak_over(|| more = Some(decoder.header().unwrap().unwrap()));
    let header = more.as_ref().unwrap();
    assert_eq!(lens(header), expect(count + 3));
    let xml = &header.jp2.as_ref().unwrap().xml;
    assert_eq!(&xml[xml.len() - 1].payload[..], b"x");
    eprintln!(
        "{} kinds x {count}: first call {built} bytes over, again {shared} \
         ({held} held), 3 more of each {grown}",
        kinds.len()
    );
    // None depends on the boxes before: a list rebuilt for them would take
    // more than 3 MB, and a tail copied on each call 1.5 to 3.5 KB for each
    // list. The 3 boxes more fill a block of each list, at most 3.5 KB, held
    // twice while it moves into its `Arc`.
    assert!(shared < 4 << 10, "{shared}");
    assert!(held < 2 << 10, "{held}");
    assert!(grown < 32 << 10, "{grown}");
    drop((first, again, more));
}

#[test]
fn a_header_call_allocates_for_the_new_boxes_alone() {
    let xml = synth::bx(b"xml ", b"x");
    check(core::slice::from_ref(&xml), 1 << 17, |n| [n, 0, 0, 0]);
    let all = [
        xml,
        synth::bx(b"uuid", &[&[7; 16][..], b"x"].concat()),
        synth::bx(b"jp2i", b"x"),
        uinf(),
    ];
    check(&all, (1 << 17) + 4 * 64 + 63, |n| [n; 4]);
}
