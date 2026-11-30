//! Once the codestream main header is whole, a call of
//! `IncrementalDecoder::header` shares it, or the error it was refused
//! with, instead of parsing it again, and no read of the header copies the
//! `PPM` data: the guard for the main header's per-call cost, whatever it
//! holds.
//!
//! Five main headers, each a large shape of the segments it holds:
//! - 256 `PPM` segments of about 64 KiB, 16.8 MB, holding about 4.19
//!   million `Nppm` records of no packet headers;
//! - the same 16.8 MB of `PPM` data as one record;
//! - 16384 components, each with a `COC`, a `QCC` and an `RGN` (541 KB);
//! - the first again, its tile-part of 1 MiB fed 64 KiB at a time;
//! - the first with its last `Nppm` one byte past the `PPM` data, refused
//!   once every record is read, whole and fed the same way.
//!
//! A later call with nothing new fed allocates under 1 KiB on the `PPM`
//! headers (25 bytes, measured), and on the components only the header's
//! entries for them: under 32 bytes a component (24, measured). Fed in
//! pieces, each call after the first that finds the main header whole
//! allocates under 1 KiB (25 bytes). `read_header` peaks under 64 KiB on
//! the `PPM` headers (31 KB, measured), as it reads the `PPM` data in place.
//! A later call on the refused header allocates under 1 KiB, whole or fed
//! in pieces (55 bytes, the error given again, measured).
//!
//! The bytes are counted with a counting global allocator, so this file
//! holds a single test. The shim is in `tests/support/alloc.rs`.

#[path = "support/alloc.rs"]
mod alloc;
#[path = "support/synth.rs"]
mod synth;
use alloc::{ALLOCATED, CURRENT, PEAK};
use std::sync::atomic::Ordering;

use rust_j2k::{DecodeOptions, IncrementalDecoder, read_header};

#[global_allocator]
static ALLOCATOR: alloc::PeakAlloc = alloc::PeakAlloc;

/// The heap peak over what was live before, and the bytes allocated, of
/// `run`.
fn measure(run: impl FnOnce()) -> (usize, usize) {
    let before = CURRENT.load(Ordering::SeqCst);
    let allocated = ALLOCATED.load(Ordering::SeqCst);
    PEAK.store(before, Ordering::SeqCst);
    run();
    (
        PEAK.load(Ordering::SeqCst) - before,
        ALLOCATED.load(Ordering::SeqCst) - allocated,
    )
}

/// `SOC`, a `SIZ` of one 64 x 64 tile of `components` components, a `COD`
/// and a `QCD`.
fn head(components: u16) -> Vec<u8> {
    let siz = synth::siz_body(
        [64, 64, 0, 0, 64, 64, 0, 0],
        &vec![[7, 1, 1]; usize::from(components)],
    );
    [
        vec![0xFF, 0x4F],
        synth::seg(0xFF51, &siz),
        synth::seg(0xFF52, &synth::cod_body(1, 0, 4, 0)),
        synth::seg(0xFF5C, &synth::qcd_none_body(0, &[8])),
    ]
    .concat()
}

/// `main` then one tile-part of `data` bytes and an `EOC`.
fn finish(main: Vec<u8>, data: usize) -> Vec<u8> {
    let mut bytes = main;
    bytes.extend(synth::tile_part(0, 0, 1, &[], &vec![0; data.max(1)]));
    bytes.extend_from_slice(&[0xFF, 0xD9]);
    bytes
}

/// A main header of 256 `PPM` segments, each of 16382 records of an `Nppm`
/// of 0, as a segment may not end inside an `Nppm` (A.7.4).
fn ppm_records() -> Vec<u8> {
    let mut bytes = head(1);
    for index in 0..=255u8 {
        let mut body = vec![index];
        body.resize(1 + 4 * 16_382, 0);
        bytes.extend(synth::seg(0xFF60, &body));
    }
    bytes
}

/// [`ppm_records`] with its last record's `Nppm` 1, one byte past the
/// `PPM` data: refused only once every record before it is read.
fn ppm_runs_past() -> Vec<u8> {
    let mut bytes = ppm_records();
    let last = bytes.len() - 1;
    bytes[last] = 1;
    bytes
}

/// A main header of 256 `PPM` segments that hold one record.
fn ppm_one_record() -> Vec<u8> {
    let mut bytes = head(1);
    let total = 256 * 65532 - 4;
    for index in 0..=255u8 {
        let mut body = vec![index];
        if index == 0 {
            body.extend((total as u32).to_be_bytes());
        }
        body.resize(65533, 0x80);
        bytes.extend(synth::seg(0xFF60, &body));
    }
    bytes
}

/// A main header of 16384 components, each with a `COC` of precincts, a
/// `QCC` and an `RGN`.
fn overrides() -> Vec<u8> {
    let mut bytes = head(16384);
    for component in 0..16384u16 {
        let index = component.to_be_bytes();
        bytes.extend(synth::seg(
            0xFF53,
            &[&index[..], &[1, 0, 4, 4, 0, 1], &[0x77]].concat(),
        ));
        let mut qcc = vec![index[0], index[1], (1 << 5) | 2];
        qcc.extend((8u16 << 11).to_be_bytes());
        bytes.extend(synth::seg(0xFF5D, &qcc));
        bytes.extend(synth::seg(0xFF5E, &[index[0], index[1], 0, 4]));
    }
    bytes
}

/// What a second call of `header` on all of `bytes` allocates.
fn later_call(bytes: &[u8]) -> usize {
    let mut decoder = IncrementalDecoder::new(DecodeOptions::default()).unwrap();
    decoder.feed(bytes);
    let first = decoder.header().expect("a header").expect("a header");
    let (_, allocated) = measure(|| {
        let again = decoder.header().expect("a header").expect("a header");
        assert_eq!(again, first);
    });
    allocated
}

/// What a second call of `header` on all of `bytes`, which it refuses,
/// allocates.
fn later_refusal(bytes: &[u8]) -> usize {
    let mut decoder = IncrementalDecoder::new(DecodeOptions::default()).unwrap();
    decoder.feed(bytes);
    let first = decoder.header().expect_err("refused");
    let mut again = None;
    let (_, allocated) = measure(|| again = Some(decoder.header()));
    let again = again.expect("measured").expect_err("refused");
    assert_eq!(again.to_string(), first.to_string());
    allocated
}

/// The most a call of `header` allocates after the first that refuses
/// `bytes`, fed 64 KiB at a time, and how many such calls there are.
fn streamed_refusal(bytes: &[u8]) -> (usize, usize) {
    let mut decoder = IncrementalDecoder::new(DecodeOptions::default()).unwrap();
    let mut refused = false;
    let mut most = 0;
    let mut calls = 0;
    for piece in bytes.chunks(64 << 10) {
        decoder.feed(piece);
        let mut header = None;
        let (_, allocated) = measure(|| header = Some(decoder.header()));
        let header = header.expect("measured");
        if refused {
            assert!(header.is_err(), "the refusal after {}", decoder.bytes_fed());
            most = most.max(allocated);
            calls += 1;
        }
        refused |= header.is_err();
    }
    (most, calls)
}

/// The most a call of `header` allocates after the first that finds the
/// main header whole in `bytes`, fed 64 KiB at a time, and how many such
/// calls there are.
fn streamed(bytes: &[u8]) -> (usize, usize) {
    let mut decoder = IncrementalDecoder::new(DecodeOptions::default()).unwrap();
    let mut whole = false;
    let mut most = 0;
    let mut calls = 0;
    for piece in bytes.chunks(64 << 10) {
        decoder.feed(piece);
        let mut header = None;
        let (_, allocated) = measure(|| header = Some(decoder.header()));
        let header = header.expect("measured").expect("no error");
        if whole {
            assert!(header.is_some(), "the header after {}", decoder.bytes_fed());
            most = most.max(allocated);
            calls += 1;
        }
        whole |= header.is_some();
    }
    (most, calls)
}

#[test]
fn a_whole_main_header_is_shared_and_its_ppm_data_read_in_place() {
    let records = finish(ppm_records(), 0);
    let one = finish(ppm_one_record(), 0);
    let components = finish(overrides(), 0);
    assert!(records.len() > 16_000_000 && one.len() > 16_000_000);

    let later = [
        later_call(&records),
        later_call(&one),
        later_call(&components),
    ];
    let one_shot = [&records, &one].map(|bytes| {
        measure(|| {
            read_header(bytes).expect("a header");
        })
        .0
    });
    let stream = finish(ppm_records(), 1 << 20);
    let (most, calls) = streamed(&stream);
    let refused = later_refusal(&finish(ppm_runs_past(), 0));
    let (most_refused, calls_refused) = streamed_refusal(&finish(ppm_runs_past(), 1 << 20));

    // Printed after the measures: the captured output is heap too.
    println!(
        "later call allocates {later:?} (PPM records, PPM one record, 16384 components); \
         read_header peaks {one_shot:?}; streamed: at most {most} over {calls} calls; \
         refused: {refused}, streamed at most {most_refused} over {calls_refused} calls"
    );
    assert!(later[0] < 1024, "{later:?}");
    assert!(later[1] < 1024, "{later:?}");
    assert!(later[2] < 16384 * 32, "{later:?}");
    for peak in one_shot {
        assert!(peak < 64 << 10, "{one_shot:?}");
    }
    assert!(calls >= 16, "{calls} calls");
    assert!(most < 1024, "at most {most} over {calls} calls");
    // A main header refused once read whole is not parsed again: a parse
    // locates its 260 segments in a list of more than 1 KiB.
    assert!(refused < 1024, "refused: {refused}");
    assert!(calls_refused >= 16, "{calls_refused} calls");
    assert!(
        most_refused < 1024,
        "refused: at most {most_refused} over {calls_refused}"
    );
}
