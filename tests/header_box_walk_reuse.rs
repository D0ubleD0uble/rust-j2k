//! `IncrementalDecoder::header` takes what the walk of the boxes before the
//! codestream read once it has found the `jp2c` box, and walks them no
//! more: the bytes fed only grow, so the boxes before that box are fixed.
//! What it takes must give what a walk gives, a fault of those boxes
//! included, in the same order as the other checks.
//!
//! JP2 files of hostile box shapes around a 3-component codestream are fed
//! a byte at a time. After each byte, `header` is called twice, and each
//! call must give what a new decoder gives on the same bytes and what the
//! two-sided oracle allows (`tests/support/header_oracle.rs`), with the
//! default options, with sRGB output, with `strict` off, and with the
//! reduction set and cleared between the calls and `finish` called after
//! each byte, which must give what a new decoder's `finish` gives.

#[path = "support/header_oracle.rs"]
mod header_oracle;
#[path = "support/held.rs"]
mod held;
#[path = "support/inconsistent.rs"]
mod inconsistent;
#[path = "support/pieces.rs"]
mod pieces;
#[path = "support/replaceable.rs"]
mod replaceable;
#[path = "support/synth.rs"]
mod synth;

use rust_j2k::{ColorOutput, DecodeOptions, IncrementalDecoder, decode_with};

/// The 24 x 16 codestream of three 8-bit components the files wrap.
fn codestream() -> Vec<u8> {
    synth::read_file(synth::fixtures("multicomponent_lossless.j2k"))
}

/// A JP2 file: the signature, `ftyp`, the `jp2h` boxes (none for an empty
/// list), the `between` boxes, the `jp2c` box `jp2c` and the `trailing`
/// boxes.
fn file(jp2h: &[&[Vec<u8>]], between: &[Vec<u8>], jp2c: &[u8], trailing: &[Vec<u8>]) -> Vec<u8> {
    let mut out = synth::JP2_SIGNATURE.to_vec();
    out.extend(synth::ftyp_jp2());
    for children in jp2h {
        out.extend(synth::bx(b"jp2h", &children.concat()));
    }
    out.extend(between.concat());
    out.extend_from_slice(jp2c);
    out.extend(trailing.concat());
    out
}

/// The hostile files, by name.
fn files() -> Vec<(&'static str, Vec<u8>)> {
    let cs = codestream();
    let jp2c = synth::bx(b"jp2c", &cs);
    let ihdr = synth::ihdr_for(&cs);
    let srgb = synth::bx(b"colr", &synth::colr_enum(16));
    let header: &[Vec<u8>] = &[ihdr.clone(), srgb.clone()];
    let free = synth::bx(b"free", &[]);
    let mut padding = vec![free; 40];
    padding.push(synth::bx(b"xml ", b"<a/>"));
    padding.push(synth::bx(b"uuid", &[7; 20]));
    let xml_after = vec![synth::bx(b"xml ", b"<b/>")];
    // A palette of 1024 entries of three columns, and a `cmap` too short
    // for it: 4 bytes where 12 are needed.
    let mut pclr = 1024u16.to_be_bytes().to_vec();
    pclr.extend([3, 7, 7, 7]);
    pclr.resize(pclr.len() + 3 * 1024, 0);
    let short_cmap = [
        ihdr.clone(),
        srgb.clone(),
        synth::bx(b"pclr", &pclr),
        synth::bx(b"cmap", &[0, 0, 1, 0]),
    ];
    let cdef = synth::cdef(&[(0, 0, 1), (1, 0, 2), (2, 0, 3)]);
    // The `jp2c` box with a 64-bit `XLBox`, and with length 0.
    let mut xl = 1u32.to_be_bytes().to_vec();
    xl.extend(b"jp2c");
    xl.extend((16 + cs.len() as u64).to_be_bytes());
    xl.extend(&cs);
    let mut open = 0u32.to_be_bytes().to_vec();
    open.extend(b"jp2c");
    open.extend(&cs);
    vec![
        (
            "boxes the metadata reports and misplaced header boxes",
            file(
                &[header],
                &[
                    padding.clone(),
                    vec![
                        synth::bx(b"colr", &[3, 0, 0]),
                        cdef.clone(),
                        synth::bx(b"bpcc", &[7, 7, 7]),
                    ],
                ]
                .concat(),
                &jp2c,
                &xml_after,
            ),
        ),
        (
            "a cmap too short for its palette",
            file(&[&short_cmap], &padding, &jp2c, &[]),
        ),
        (
            "a bpcc of the wrong length",
            file(
                &[&[ihdr.clone(), synth::bx(b"bpcc", &[7, 7])]],
                &padding,
                &jp2c,
                &[],
            ),
        ),
        ("no jp2h", file(&[], &padding, &jp2c, &[])),
        (
            "a misplaced colr of 2 bytes",
            file(
                &[header],
                &[padding.clone(), vec![synth::bx(b"colr", &[1, 0])]].concat(),
                &jp2c,
                &[],
            ),
        ),
        (
            "an ICC profile, and a second jp2h",
            file(
                &[
                    &[
                        ihdr.clone(),
                        synth::bx(b"colr", &synth::colr_icc(&[9; 128])),
                    ],
                    &[ihdr.clone(), cdef.clone()],
                ],
                &padding,
                &jp2c,
                &xml_after,
            ),
        ),
        (
            "a jp2c box with an XLBox",
            file(&[header], &padding, &xl, &xml_after),
        ),
        (
            "a jp2c box of length 0",
            file(&[header], &padding, &open, &[]),
        ),
        // A `colr` after the codestream is checked against whether one with
        // `METH` 1 or 2 came before it, which a later call takes from what
        // the walk before the codestream read.
        (
            "a colr of METH 1 cut short after the codestream",
            file(
                &[header],
                &padding,
                &jp2c,
                &[synth::bx(b"colr", &[1, 0, 0, 0])],
            ),
        ),
        (
            "a colr of METH 2 with no profile after the codestream",
            file(
                &[header],
                &padding,
                &jp2c,
                &[synth::bx(b"colr", &[2, 0, 0])],
            ),
        ),
    ]
}

/// Feed `bytes` a byte at a time under `options`, calling `header` twice
/// after each byte; with `flip`, also with the reduction set to 1 and back,
/// and `finish` after each byte. Each call is held to a new decoder and to
/// the oracle.
fn feed_every_byte(name: &str, bytes: &[u8], options: &DecodeOptions, flip: bool) {
    let reduced = options.clone().with_resolution_reduction(1);
    let fresh = |prefix: &[u8], options: &DecodeOptions| {
        let mut decoder = IncrementalDecoder::new(options.clone()).unwrap();
        decoder.feed(prefix);
        decoder
    };
    let mut decoder = IncrementalDecoder::new(options.clone()).unwrap();
    for (at, byte) in bytes.iter().enumerate() {
        decoder.feed(&[*byte]);
        let prefix = &bytes[..=at];
        let where_ = format!("{name}, {} bytes", at + 1);
        let new = fresh(prefix, options);
        let want = format!("{:?}", new.header());
        for call in 0..2 {
            let got = decoder.header();
            assert_eq!(format!("{got:?}"), want, "{where_}, call {call}");
            header_oracle::check(&got, prefix, options, &where_);
        }
        if flip {
            decoder.set_resolution_reduction(1).unwrap();
            let got = decoder.header();
            let new_reduced = fresh(prefix, &reduced);
            assert_eq!(
                format!("{got:?}"),
                format!("{:?}", new_reduced.header()),
                "{where_}, reduced"
            );
            header_oracle::check(&got, prefix, &reduced, &where_);
            assert_eq!(
                format!("{:?}", decoder.finish()),
                format!("{:?}", new_reduced.finish()),
                "{where_}, finish reduced"
            );
            decoder.set_resolution_reduction(0).unwrap();
            assert_eq!(format!("{:?}", decoder.header()), want, "{where_}, back");
            assert_eq!(
                format!("{:?}", decoder.finish()),
                format!("{:?}", new.finish()),
                "{where_}, finish"
            );
        }
    }
    if flip {
        assert_eq!(
            format!("{:?}", decoder.finish()),
            format!("{:?}", decode_with(bytes, options)),
            "{name}: finish on the whole file"
        );
    }
}

#[test]
fn header_after_each_byte_of_hostile_boxes_is_a_read_from_the_start() {
    let modes = [
        ("default", DecodeOptions::default(), false),
        (
            "sRGB",
            DecodeOptions::default().with_color(ColorOutput::Srgb),
            false,
        ),
        (
            "strict off",
            DecodeOptions::default().with_strict(false),
            false,
        ),
        ("reduction and finish", DecodeOptions::default(), true),
    ];
    for (name, bytes) in files() {
        for (mode, options, flip) in &modes {
            feed_every_byte(&format!("{name} ({mode})"), &bytes, options, *flip);
        }
    }
}

/// A refusal of the options (a reduction of 30 levels) keeps the lists of
/// the boxes before the codestream, as other options can lift it: a later
/// call that passes, under the options set back, lists every box as a new
/// decoder does, those before the codestream and those after it.
#[test]
fn a_refusal_of_the_options_keeps_the_lists() {
    let cs = codestream();
    let header = [
        synth::ihdr_for(&cs),
        synth::bx(b"colr", &synth::colr_enum(16)),
    ];
    let mut between = vec![synth::bx(b"xml ", b"<a/>"); 3];
    between.push(synth::bx(b"uuid", &[7; 20]));
    let bytes = file(
        &[&header],
        &between,
        &synth::bx(b"jp2c", &cs),
        &[synth::bx(b"xml ", b"<b/>")],
    );
    let options = DecodeOptions::default();
    let want = {
        let mut decoder = IncrementalDecoder::new(options.clone()).unwrap();
        decoder.feed(&bytes);
        format!("{:?}", decoder.header())
    };
    assert!(want.starts_with("Ok(Some("), "{want}");
    // At each cut from inside the `jp2c` box's header on, and the whole file.
    let jp2c = bytes.len() - cs.len() - 8 - 12;
    for end in jp2c..=bytes.len() {
        let mut decoder = IncrementalDecoder::new(options.clone()).unwrap();
        decoder.feed(&bytes[..end]);
        let first = format!("{:?}", decoder.header());
        decoder.set_resolution_reduction(30).unwrap();
        let refused = format!("{:?}", decoder.header());
        decoder.set_resolution_reduction(0).unwrap();
        let again = format!("{:?}", decoder.header());
        assert_eq!(again, first, "{end} bytes, after {refused}");
        if end == bytes.len() {
            assert!(
                refused.starts_with("Err(") && !refused.starts_with("Err(Incomplete"),
                "{refused}"
            );
            assert_eq!(again, want);
        }
    }
}
