//! Under `ColorOutput::Srgb`, `IncrementalDecoder::header` plans the sRGB
//! step on each call, and a plan of an ICC profile reads its curves and
//! builds a transform: up to milliseconds and a few hundred KB. The decoder
//! keeps what it read and built of the profile, so a later call with
//! nothing new fed builds none of it again. This runs every profile in
//! `icc/profiles.json` that OpenJPEG converts, RGB and gray.
//!
//! The bytes are counted with a counting global allocator, so this file holds
//! a single test. The shim is in `tests/support/alloc.rs`.

#[path = "support/alloc.rs"]
mod alloc;
#[path = "support/synth.rs"]
mod synth;
use alloc::ALLOCATED;
use std::sync::atomic::Ordering;

use rust_j2k::{ColorOutput, ColorSpace, DecodeOptions, IncrementalDecoder};

#[global_allocator]
static ALLOCATOR: alloc::PeakAlloc = alloc::PeakAlloc;

fn hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn a_later_srgb_header_builds_no_transform() {
    let text = String::from_utf8(synth::read_file(synth::fixtures("icc/profiles.json"))).unwrap();
    let profiles: serde_json::Value = serde_json::from_str(&text).unwrap();
    let options = DecodeOptions::default().with_color(ColorOutput::Srgb);
    let (mut most, mut converted) = (0, 0);
    for case in profiles["cases"].as_array().unwrap() {
        // OpenJPEG's planes are given for the profiles it converts.
        if case.get("planes").is_none() {
            continue;
        }
        let name = case["name"].as_str().unwrap();
        let source = case["codestream"].as_str().unwrap();
        let file = profiles["codestreams"][source]["file"].as_str().unwrap();
        let codestream = synth::read_file(synth::fixtures(file));
        let header = vec![
            synth::ihdr_for(&codestream),
            synth::bx(
                b"colr",
                &synth::colr_icc(&hex(case["profile"].as_str().unwrap())),
            ),
        ];
        let bytes = synth::jp2_file(&header, &[], &codestream, &[]);

        let mut decoder = IncrementalDecoder::new(options.clone()).unwrap();
        decoder.feed(&bytes);
        let Ok(Some(first)) = decoder.header() else {
            continue;
        };
        // Converted, and not left as coded under the profile.
        if !matches!(
            first.jp2.as_ref().unwrap().color,
            ColorSpace::Srgb | ColorSpace::Grayscale
        ) {
            continue;
        }
        converted += 1;
        let before = ALLOCATED.load(Ordering::SeqCst);
        let again = decoder.header().unwrap().unwrap();
        let allocated = ALLOCATED.load(Ordering::SeqCst) - before;
        assert_eq!(again, first, "{name}");
        // About 2 KB, the header's own and the tag table each plan reads
        // (4.3 KB for a profile of 100 tags); one transform built is 50 to
        // 400 KB.
        assert!(
            allocated < 8 << 10,
            "{name}: a later call allocated {allocated}"
        );
        most = most.max(allocated);
    }
    eprintln!("{converted} profiles converted: a later call allocated at most {most} bytes");
    assert!(converted > 100, "{converted}");
}
