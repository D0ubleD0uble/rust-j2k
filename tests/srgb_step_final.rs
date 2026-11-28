//! When `IncrementalDecoder::header` and `refine` give a refusal of the sRGB
//! step of a JP2 file, and when they hold it.
//!
//! The decode plans the sRGB step after it checks the boxes after the
//! codestream and before it parses any tile-part. So while a box still to
//! come there can be at fault, which comes first, the refusal is held. A
//! `colr` of length 0 that passes now passes whatever bytes follow, and a
//! `colr` after the codestream does not change the color space, so after
//! one, as after an `xml ` of length 0, a refusal no byte changes is given
//! at once: an unconverted color space, or chroma replication on part of
//! the image. A refusal of the step's output under the sample limit that
//! more bytes lift (`Default` or `Raised`) is still held after such a
//! `colr`, and `refine` waits on it; under `AtMost`, or past the address
//! space under `Unlimited`, no byte lifts it, and it is given at once.
//!
//! Each call is checked from both sides by the `header_split` target's
//! oracle (`support/header_oracle.rs`).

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

use rust_j2k::{
    ColorOutput, DecodeOptions, Error, IncrementalDecoder, LimitKind, Refined, Region, SampleLimit,
    Waiting, Window, read_header_with,
};

/// A `colr` of length 0 that passes whatever follows: `METH` 1, sRGB.
const PASSING_COLR: &[u8] = b"\0\0\0\0colr\x01\0\0\0\0\0\x10";

/// A `bpcc` of length 0 holding a byte for each of three components. It
/// passes now, and one byte more puts it at fault.
const BPCC: &[u8] = b"\0\0\0\0bpcc\x07\x07\x07";

/// An `xml ` of length 0, a type the decode does not check there.
const XML: &[u8] = b"\0\0\0\0xml ";

/// `tests/fixtures/jp2_sycc_420_even.jp2`: a 13 x 11 sYCC 4:2:0 file whose
/// codestream ends at its `EOC`, at the end of the file.
fn sycc() -> Vec<u8> {
    synth::read_file(synth::fixtures("jp2_sycc_420_even.jp2"))
}

/// That file with its `colr` changed to enumerated color space 12 (CMYK),
/// which sRGB output does not convert.
fn cmyk() -> Vec<u8> {
    let mut file = sycc();
    let colr = file
        .windows(5)
        .position(|w| w == b"colr\x01")
        .expect("a colr");
    assert_eq!(file[colr + 10], 18, "sYCC");
    file[colr + 10] = 12;
    file
}

fn srgb(limit: SampleLimit) -> DecodeOptions {
    DecodeOptions::default()
        .with_strict(false)
        .with_color(ColorOutput::Srgb)
        .with_sample_limit(limit)
}

/// What `refine` gives on a decoder fed `file` under `options`.
fn refined(file: &[u8], options: &DecodeOptions) -> Result<Refined, Error> {
    let mut decoder = IncrementalDecoder::new(options.clone()).unwrap();
    decoder.feed(file);
    decoder.refine()
}

/// `header` on a decoder fed `file` one byte at a time under `options`,
/// checked by the oracle after each feed, and again at the end. Returns
/// what it gives on the whole file.
fn header_fed_bytewise(file: &[u8], options: &DecodeOptions, name: &str) -> String {
    let mut decoder = IncrementalDecoder::new(options.clone()).unwrap();
    for fed in 1..=file.len() {
        decoder.feed(&file[fed - 1..fed]);
        header_oracle::check_call(
            &decoder,
            file,
            fed,
            fed == file.len(),
            &format!("{name} at {fed}"),
        );
    }
    format!("{:?}", inconsistent::checked(decoder.header()))
}

fn unsupported(text: &str, what: &str) -> bool {
    text.starts_with("Err(Unsupported(") && text.contains(what)
}

/// The file of the first repro: the color space no conversion takes is
/// refused for good after a passing `colr` of length 0.
#[test]
fn a_color_space_sycc_does_not_convert_is_given_after_a_passing_colr() {
    let file = [&cmyk()[..], PASSING_COLR].concat();
    let options = srgb(SampleLimit::Default);
    assert!(matches!(
        read_header_with(&file, &options),
        Err(Error::Unsupported(_))
    ));
    let got = header_fed_bytewise(&file, &options, "cmyk, colr");
    assert!(unsupported(&got, "enumerated color space 12"), "{got}");
    assert!(
        matches!(refined(&file, &options), Err(Error::Unsupported(_))),
        "refine"
    );
}

/// Chroma replication on part of the image is refused for good after a
/// passing `colr` of length 0 (the second repro).
#[test]
fn replication_on_part_of_the_image_is_given_after_a_passing_colr() {
    let file = [&sycc()[..], PASSING_COLR].concat();
    let options = srgb(SampleLimit::Default).with_region(Region::Window(Window::new(6, 6, 10, 10)));
    let got = header_fed_bytewise(&file, &options, "sycc window, colr");
    assert!(unsupported(&got, "an area smaller than the image"), "{got}");
    assert!(
        matches!(refined(&file, &options), Err(Error::Unsupported(_))),
        "refine"
    );
}

/// An `xml ` of length 0 there gives the refusal at once too.
#[test]
fn an_xml_of_length_0_gives_the_same() {
    let file = [&cmyk()[..], XML].concat();
    let options = srgb(SampleLimit::Default);
    let got = header_fed_bytewise(&file, &options, "cmyk, xml");
    assert!(unsupported(&got, "enumerated color space 12"), "{got}");
    assert!(matches!(
        refined(&file, &options),
        Err(Error::Unsupported(_))
    ));
}

/// Cut inside the type of that `xml `, where its bytes so far start no type
/// the decode checks, the refusal is given at once too, and `refine` gives
/// it. Cut inside a type that starts `colr`, or before the type, it is
/// held, as the box can still be a `colr` at fault.
#[test]
fn a_cut_type_that_starts_no_checked_type_gives_the_refusal() {
    let file = cmyk();
    let options = srgb(SampleLimit::Default);
    for (kind, given) in [
        (&b""[..], false),
        (b"c", false),
        (b"co", false),
        (b"col", false),
        (b"x", true),
        (b"xm", true),
        (b"xml", true),
    ] {
        let prefix = [&file[..], &[0, 0, 0, 0], kind].concat();
        let at = format!("cut at {:?}", String::from_utf8_lossy(kind));
        let mut decoder = IncrementalDecoder::new(options.clone()).unwrap();
        decoder.feed(&prefix);
        let got = inconsistent::checked(decoder.header());
        header_oracle::check(&got, &prefix, &options, &at);
        let refined = refined(&prefix, &options);
        if given {
            assert!(
                unsupported(&format!("{got:?}"), "enumerated color space 12"),
                "{at}: {got:?}"
            );
            assert!(matches!(refined, Err(Error::Unsupported(_))), "{at}");
        } else {
            assert!(matches!(got, Ok(Some(_))), "{at}: {got:?}");
            assert!(
                matches!(refined, Ok(Refined::Waiting(Waiting::Held { .. }))),
                "{at}: {refined:?}"
            );
        }
    }
}

/// The oracle's [`held::after_settles`], which keeps it from allowing a hold
/// as the header with the channels as coded, agrees with when `header`
/// gives the refusal at once, on the walk after the codestream: over an
/// `XLBox`, at a `jp2c`, and at a type cut short. An `XLBox` shorter than
/// its header is a fault given at once, which the oracle does not settle.
#[test]
fn the_oracle_settles_the_walk_where_header_gives_the_refusal() {
    let file = cmyk();
    let options = srgb(SampleLimit::Default);
    // An `XLBox` box of 20 bytes, `xxxx`, holding 4.
    let xlbox: &[u8] = b"\0\0\0\x01xxxx\0\0\0\0\0\0\0\x14abcd";
    for (suffix, settles) in [
        (&b""[..], false),
        (XML, true),
        (b"\0\0\0\0", false),
        (b"\0\0\0\0x", true),
        (b"\0\0\0\0c", false),
        (b"\0\0\0\x08jp2c", true),
        (b"\0\0\0\x01xxxx\0\0\0\x01\0\0\0\0", true),
        (b"\0\0\0\x01xxxx\0\0\0", false),
        (&[xlbox, XML].concat(), true),
        (&[xlbox, b"\0\0\0\0x"].concat(), true),
        (&[xlbox, b"\0\0\0\0c"].concat(), false),
        (&xlbox[..19], false),
    ] {
        let prefix = [&file[..], suffix].concat();
        let at = format!("{:?}", String::from_utf8_lossy(suffix));
        assert_eq!(held::after_settles(&prefix), settles, "{at}");
        let mut decoder = IncrementalDecoder::new(options.clone()).unwrap();
        decoder.feed(&prefix);
        let got = inconsistent::checked(decoder.header());
        header_oracle::check(&got, &prefix, &options, &at);
        assert_eq!(got.is_err(), settles, "{at}: {got:?}");
    }
    let short = [&file[..], b"\0\0\0\x01xxxx\0\0\0\0\0\0\0\x08"].concat();
    assert!(!held::after_settles(&short));
    let mut decoder = IncrementalDecoder::new(options.clone()).unwrap();
    decoder.feed(&short);
    let got = inconsistent::checked(decoder.header());
    header_oracle::check(&got, &short, &options, "an XLBox of 8");
    assert!(matches!(got, Err(Error::FileFormat(_))), "{got:?}");
}

/// A `bpcc` of length 0 there can still turn at fault, which comes first,
/// so the refusal is held, and `refine` waits on it.
#[test]
fn a_bpcc_of_length_0_still_holds_the_refusal() {
    let file = [&cmyk()[..], BPCC].concat();
    let options = srgb(SampleLimit::Default);
    assert!(matches!(
        read_header_with(&file, &options),
        Err(Error::Unsupported(_))
    ));
    assert!(matches!(
        read_header_with(&[&file[..], &[7]].concat(), &options),
        Err(Error::FileFormat(_))
    ));
    let got = header_fed_bytewise(&file, &options, "cmyk, bpcc");
    assert!(got.starts_with("Ok(Some("), "{got}");
    assert!(
        matches!(
            refined(&file, &options),
            Ok(Refined::Waiting(Waiting::Held {
                error: Error::Unsupported(_),
                ..
            }))
        ),
        "refine"
    );
}

/// A `colr` of length 0 holding only its `METH` is at fault now, and more
/// bytes can make it pass. That fault comes before the sRGB step, so it is
/// held, and the refusal of the step behind it is not given in its place.
#[test]
fn a_colr_of_length_0_at_fault_is_held_before_the_refusal() {
    let file = [&cmyk()[..], b"\0\0\0\0colr\x01"].concat();
    let options = srgb(SampleLimit::AtMost(1 << 29));
    assert!(matches!(
        read_header_with(&file, &options),
        Err(Error::FileFormat(_))
    ));
    let got = header_fed_bytewise(&file, &options, "cmyk, short colr");
    assert!(got.starts_with("Ok(Some("), "{got}");
    assert!(
        matches!(
            refined(&file, &options),
            Ok(Refined::Waiting(Waiting::Held {
                error: Error::FileFormat(_),
                ..
            }))
        ),
        "refine"
    );
}

/// A JP2 file of one `side` x `side` sYCC 4:2:0 tile with no data, whose
/// codestream ends at its `EOC`, then `after`. The components a decode
/// reads hold 1.5 samples a pixel, and the sRGB output 3.
fn large_sycc(side: u32, after: &[u8]) -> Vec<u8> {
    let levels = 5;
    let mut codestream = vec![0xFF, 0x4F];
    codestream.extend(synth::seg(
        0xFF51,
        &synth::siz_body(
            [side, side, 0, 0, side, side, 0, 0],
            &[[7, 1, 1], [7, 2, 2], [7, 2, 2]],
        ),
    ));
    codestream.extend(synth::seg(0xFF52, &synth::cod_body(1, levels, 4, 0)));
    codestream.extend(synth::seg(
        0xFF5C,
        &synth::qcd_none_body(1, &vec![9; 1 + 3 * usize::from(levels)]),
    ));
    codestream.extend(synth::tile_part(0, 0, 1, &[], &[]));
    codestream.extend([0xFF, 0xD9]);
    let header = [
        synth::ihdr_for(&codestream),
        synth::bx(b"colr", &synth::colr_enum(18)),
    ];
    [&synth::jp2_file(&header, &[], &codestream, &[])[..], after].concat()
}

/// Whether `result` is the sRGB step's refusal of its output under the
/// sample limit, of `kind`.
fn output_refused<T>(result: &Result<T, Error>, kind: LimitKind) -> bool {
    matches!(result, Err(Error::Limit(limit))
        if limit.kind() == kind && limit.to_string().contains("sRGB output"))
}

/// 2^28 pixels: the components fit the default limit of 2^29 samples, and
/// the sRGB output, 3 x 2^28, does not, which a longer input lifts. After a
/// passing `colr` of length 0, `header` still holds that refusal, as for a
/// tile cap, and `refine` waits on it; under `AtMost` no byte lifts it, and
/// both give it at once.
#[test]
fn an_output_refusal_more_bytes_lift_is_held_and_a_ceiling_gives_it() {
    let file = large_sycc(1 << 14, PASSING_COLR);
    for limit in [SampleLimit::Default, SampleLimit::Raised(1)] {
        let options = srgb(limit.clone());
        assert!(
            output_refused(&read_header_with(&file, &options), LimitKind::Samples),
            "{limit:?}"
        );
        let mut decoder = IncrementalDecoder::new(options.clone()).unwrap();
        decoder.feed(&file);
        let got = inconsistent::checked(decoder.header());
        assert!(matches!(got, Ok(Some(_))), "{limit:?}: {got:?}");
        header_oracle::check(&got, &file, &options, &format!("{limit:?}"));
        assert!(
            matches!(
                refined(&file, &options),
                Ok(Refined::Waiting(Waiting::SampleLimit { .. }))
            ),
            "{limit:?}: refine"
        );
    }
    let options = srgb(SampleLimit::AtMost(1 << 29));
    let mut decoder = IncrementalDecoder::new(options.clone()).unwrap();
    decoder.feed(&file);
    let got = inconsistent::checked(decoder.header());
    assert!(output_refused(&got, LimitKind::Samples), "{got:?}");
    header_oracle::check(&got, &file, &options, "AtMost");
    assert!(output_refused(
        &refined(&file, &options),
        LimitKind::Samples
    ));
}

/// 2^60 pixels: under `Unlimited` the components fit what the target can
/// address and the sRGB output does not, which no limit admits, so after a
/// passing `colr` of length 0 `header` and `refine` give it at once.
#[cfg(target_pointer_width = "64")]
#[test]
fn an_output_past_the_address_space_is_given_after_a_passing_colr() {
    let file = large_sycc(1 << 30, PASSING_COLR);
    let options = srgb(SampleLimit::Unlimited);
    let mut decoder = IncrementalDecoder::new(options.clone()).unwrap();
    decoder.feed(&file);
    let got = inconsistent::checked(decoder.header());
    assert!(output_refused(&got, LimitKind::AddressSpace), "{got:?}");
    header_oracle::check(&got, &file, &options, "Unlimited");
    assert!(output_refused(
        &refined(&file, &options),
        LimitKind::AddressSpace
    ));
}
