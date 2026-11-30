//! JP2 box-layer tests: what decodes, and the typed error for every malformed
//! or unsupported box shape. Each test goes through the public [`decode`], so
//! the container sniffing and the glue are under test too.
//!
//! The codestream is a committed lossless fixture (24x16, three 8-bit
//! components); the boxes around it are built here byte by byte.

use super::SIGNATURE;
use crate::synth;
use crate::{
    Association, ChannelDefinition, ChannelType, ColorSpace, ColorSpecification, DecodeOptions,
    Error, FileType, Image, ImageHeader, Jp2Metadata, Ratio, Res, Resolution, UuidBox, XmlBox,
    decode, decode_with, read_header,
};
use synth::bx;

mod after;
mod channels;
mod cut;
mod matrix;
mod palette;
mod rreq;
mod uuid_info;

thread_local! {
    /// The bytes of the whole top-level boxes the box walks have read on
    /// this thread, but for the `jp2c` box, which is sliced, not read.
    pub(crate) static BOX_BYTES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// The bytes the walks after a `jp2c` box's start have stepped over on
    /// this thread: the main header and tile-parts where the codestream
    /// ends ([`super::after::codestream_end`]), and the headers of the
    /// whole boxes after it ([`super::boxes::walk_after_codestream_kept`]),
    /// which is all the walk reads of them.
    pub(crate) static AFTER_BYTES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

const CODESTREAM: &[u8] = include_bytes!("../../tests/fixtures/multicomponent_lossless.j2k");
const WIDTH: u32 = 24;
const HEIGHT: u32 = 16;
const COMPONENTS: u16 = 3;

/// A box with `LBox = 1` and a 64-bit `XLBox`.
fn xl_box(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = 1u32.to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(&(16 + payload.len() as u64).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// A box with `LBox = 0`: it runs to the end of the file.
fn open_box(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = 0u32.to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    out
}

/// A box header claiming `lbox` bytes, with no contents after it.
fn header_only(lbox: u32, kind: &[u8; 4]) -> Vec<u8> {
    let mut out = lbox.to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out
}

/// A box header with `LBox = 1` and the given `XLBox`, with no contents.
fn xl_header_only(xlbox: u64, kind: &[u8; 4]) -> Vec<u8> {
    let mut out = header_only(1, kind);
    out.extend_from_slice(&xlbox.to_be_bytes());
    out
}

fn ftyp(brand: &[u8; 4], compatible: &[&[u8; 4]]) -> Vec<u8> {
    let mut payload = brand.to_vec();
    payload.extend_from_slice(&0u32.to_be_bytes()); // MinV
    for code in compatible {
        payload.extend_from_slice(*code);
    }
    bx(b"ftyp", &payload)
}

fn jp2_ftyp() -> Vec<u8> {
    ftyp(b"jp2 ", &[b"jp2 "])
}

fn ihdr(height: u32, width: u32, components: u16) -> Vec<u8> {
    let mut payload = height.to_be_bytes().to_vec();
    payload.extend_from_slice(&width.to_be_bytes());
    payload.extend_from_slice(&components.to_be_bytes());
    payload.extend_from_slice(&[7, 7, 0, 0]); // BPC 8-bit unsigned, C, UnkC, IPR
    bx(b"ihdr", &payload)
}

fn good_ihdr() -> Vec<u8> {
    ihdr(HEIGHT, WIDTH, COMPONENTS)
}

/// An enumerated sRGB color specification.
fn colr() -> Vec<u8> {
    bx(b"colr", &[1, 0, 0, 0, 0, 0, 16])
}

fn jp2h(children: &[Vec<u8>]) -> Vec<u8> {
    bx(b"jp2h", &children.concat())
}

fn good_jp2h() -> Vec<u8> {
    jp2h(&[good_ihdr(), colr()])
}

fn jp2c() -> Vec<u8> {
    bx(b"jp2c", CODESTREAM)
}

/// The signature box followed by `boxes`.
fn file(boxes: &[Vec<u8>]) -> Vec<u8> {
    let mut out = SIGNATURE.to_vec();
    out.extend_from_slice(&boxes.concat());
    out
}

/// The smallest JP2 file: signature, `ftyp`, `jp2h` with `ihdr` + `colr`,
/// `jp2c`.
fn minimal() -> Vec<u8> {
    file(&[jp2_ftyp(), good_jp2h(), jp2c()])
}

/// What `decode` gives for the bare codestream.
fn raw() -> Image {
    decode(CODESTREAM).expect("the fixture codestream decodes")
}

/// Assert `bytes` decode to the bare codestream's components, with the
/// metadata a JP2 file carries today.
#[track_caller]
fn assert_decodes_like_raw(bytes: &[u8]) {
    let image = decode(bytes).unwrap_or_else(|e| panic!("JP2 decode failed: {e}"));
    let raw = raw();
    assert_eq!((image.width, image.height), (raw.width, raw.height));
    assert_eq!(image.components, raw.components);
    assert!(image.jp2.is_some(), "a JP2 file carries metadata");
}

#[track_caller]
fn file_format(bytes: &[u8], fragment: &str) {
    match decode(bytes) {
        Err(Error::FileFormat(message)) => assert!(
            message.message().contains(fragment),
            "expected a FileFormat error mentioning {fragment:?}, got {message:?}"
        ),
        other => panic!("expected FileFormat mentioning {fragment:?}, got {other:?}"),
    }
}

#[track_caller]
fn incomplete(bytes: &[u8], fragment: &str) {
    match decode(bytes) {
        Err(Error::Incomplete(message)) => assert!(
            message.message().contains(fragment),
            "expected an Incomplete error mentioning {fragment:?}, got {message:?}"
        ),
        other => panic!("expected Incomplete mentioning {fragment:?}, got {other:?}"),
    }
}

#[track_caller]
fn unsupported(bytes: &[u8], fragment: &str) {
    match decode(bytes) {
        Err(Error::Unsupported(message)) => assert!(
            message.message().contains(fragment),
            "expected an Unsupported error mentioning {fragment:?}, got {message:?}"
        ),
        other => panic!("expected Unsupported mentioning {fragment:?}, got {other:?}"),
    }
}

/// The payloads of a file's `xml ` boxes, in order.
fn xml_payloads(metadata: &Jp2Metadata) -> Vec<&[u8]> {
    metadata.xml.iter().map(|x| &x.payload[..]).collect()
}

#[test]
fn the_fixture_is_what_the_tests_assume() {
    let raw = raw();
    assert_eq!((raw.width, raw.height), (WIDTH, HEIGHT));
    assert_eq!(raw.components.len(), usize::from(COMPONENTS));
    assert_eq!(raw.jp2, None, "a raw codestream carries no JP2 metadata");
}

#[test]
fn a_minimal_jp2_decodes_to_its_codestream() {
    assert_decodes_like_raw(&minimal());
}

/// The skeleton every JP2 decode carries without `cdef` or `pclr`: the color
/// space from `colr`, one color channel per component, no palette.
#[test]
fn a_jp2_decode_carries_the_metadata_skeleton() {
    let image = decode(&minimal()).expect("decodes");
    let color = |n| ChannelDefinition {
        kind: ChannelType::Color,
        association: Association::Color(n),
    };
    assert_eq!(
        image.jp2,
        Some(Jp2Metadata {
            color: ColorSpace::Srgb,
            channels: vec![color(1), color(2), color(3)],
            palette_applied: false,
            palette: None,
            channel_mapping: None,
            channel_definitions: None,
            resolution: Resolution::default(),
            xml: Default::default(),
            uuid: Default::default(),
            ipr: Default::default(),
            uuid_info: Default::default(),
            image_header: ImageHeader {
                compression: 7,
                unknown_color_space: 0,
                ipr_flag: 0,
            },
            color_specifications: {
                let mut list = crate::MetadataList::default();
                list.extend([ColorSpecification {
                    method: 1,
                    precedence: 0,
                    approximation: 0,
                    payload: crate::Payload::copy_of(&[0, 0, 0, 16]),
                }]);
                list
            },
            file_type: FileType {
                brand: *b"jp2 ",
                minor_version: 0,
                compatibility: {
                    let mut list = crate::MetadataList::default();
                    list.extend([*b"jp2 "]);
                    list
                },
            },
            reader_requirements: None,
        })
    );
}

#[test]
fn a_jp2c_with_a_64_bit_length_decodes() {
    assert_decodes_like_raw(&file(&[
        jp2_ftyp(),
        good_jp2h(),
        xl_box(b"jp2c", CODESTREAM),
    ]));
}

/// `ihdr` is checked against the full-resolution image area, so a reduced
/// decode of a JP2 file works and equals the reduced codestream decode.
#[test]
fn a_reduced_decode_of_a_jp2_matches_its_codestream() {
    let options = DecodeOptions::default().with_resolution_reduction(1);
    let file = decode_with(&minimal(), &options).expect("reduced JP2 decode");
    let raw = decode_with(CODESTREAM, &options).expect("reduced codestream decode");
    assert_eq!((file.width, file.height), (raw.width, raw.height));
    assert_eq!((file.width, file.height), (WIDTH / 2, HEIGHT / 2));
    assert_eq!(file.components, raw.components);
    assert!(file.jp2.is_some());
}

#[test]
fn a_last_jp2c_with_length_zero_decodes() {
    assert_decodes_like_raw(&file(&[
        jp2_ftyp(),
        good_jp2h(),
        open_box(b"jp2c", CODESTREAM),
    ]));
}

/// Unknown boxes are skipped at the top level and inside `jp2h`, a 64-bit
/// length on another box is read, and a second `ihdr` is ignored.
#[test]
fn unknown_and_repeated_boxes_are_skipped() {
    assert_decodes_like_raw(&file(&[
        jp2_ftyp(),
        bx(b"xml ", b"<a/>"),
        xl_box(b"uuid", &[0; 20]),
        jp2h(&[good_ihdr(), bx(b"zzzz", b"unknown"), colr(), ihdr(1, 1, 1)]),
        bx(b"xml ", b"<b/>"),
        jp2c(),
    ]));
}

/// Only the first `jp2c` is the codestream (I.5.4). OpenJPEG then walks what
/// follows it and accepts anything it cannot follow, so these all decode
/// (each measured with `opj_decompress` 2.5.0, which warns at most).
#[test]
fn bytes_after_the_codestream_that_openjpeg_accepts_decode() {
    let tails: Vec<(&str, Vec<u8>)> = vec![
        ("a second jp2c", bx(b"jp2c", b"not a codestream")),
        (
            "a bad length after a second jp2c, which ends the walk",
            [bx(b"jp2c", b"zz"), header_only(3, b"junk")].concat(),
        ),
        ("a box past the end of the file", header_only(100, b"junk")),
        (
            "a bad length after a box past the end",
            [header_only(100, b"junk"), header_only(3, b"junk")].concat(),
        ),
        ("ASCII text", b"hello, trailing text\n".to_vec()),
        ("three bytes", b"abc".to_vec()),
        ("seven zero bytes", vec![0; 7]),
        ("sixteen zero bytes (LBox 0)", vec![0; 16]),
        ("LBox 0", [header_only(0, b"junk"), b"zz".to_vec()].concat()),
        (
            "a truncated XLBox field",
            [header_only(1, b"junk"), vec![0; 3]].concat(),
        ),
        ("a well-formed box", bx(b"xml ", b"<after/>")),
    ];
    for (what, tail) in tails {
        let mut bytes = minimal();
        bytes.extend_from_slice(&tail);
        let image = decode(&bytes).unwrap_or_else(|e| panic!("{what}: {e}"));
        assert_eq!(image.components, raw().components, "{what}");
    }
}

/// The two faults OpenJPEG does reject after the codestream: a box whose
/// `LBox` is 2..=7, or whose `XLBox` is below 16, wherever the walk reaches it.
#[test]
fn a_short_box_length_after_the_codestream_is_rejected() {
    for lbox in 2..=7 {
        let mut bytes = minimal();
        bytes.extend_from_slice(&header_only(lbox, b"junk"));
        file_format(&bytes, "after the codestream has length");
    }
    for xlbox in [0, 8, 15] {
        let mut bytes = minimal();
        bytes.extend_from_slice(&xl_header_only(xlbox, b"junk"));
        file_format(&bytes, "after the codestream has `XLBox`");
    }
    // Reached after well-formed boxes of both length forms.
    let mut bytes = minimal();
    bytes.extend_from_slice(&bx(b"xml ", b"<a/>"));
    bytes.extend_from_slice(&xl_box(b"uuid", &[0; 8]));
    bytes.extend_from_slice(&header_only(3, b"junk"));
    file_format(&bytes, "after the codestream has length 3");
}

/// A JPX-branded file that lists `jp2 ` as compatible is read; so is a `jp2 `
/// brand with an empty compatibility list.
#[test]
fn jp2_compatibility_in_brand_or_list_is_enough() {
    assert_decodes_like_raw(&file(&[
        ftyp(b"jpx ", &[b"jpx ", b"jp2 "]),
        good_jp2h(),
        jp2c(),
    ]));
    assert_decodes_like_raw(&file(&[ftyp(b"jp2 ", &[]), good_jp2h(), jp2c()]));
}

/// A JPH file (ISO/IEC 15444-15 D.3) is read whether `jph ` is its brand or
/// only in its compatibility list, and the brand is reported as stored.
#[test]
fn jph_compatibility_in_brand_or_list_is_enough() {
    for bytes in [
        file(&[ftyp(b"jph ", &[b"jph "]), good_jp2h(), jp2c()]),
        file(&[ftyp(b"jph ", &[]), good_jp2h(), jp2c()]),
        file(&[ftyp(b"jpx ", &[b"jpx ", b"jph "]), good_jp2h(), jp2c()]),
    ] {
        assert_decodes_like_raw(&bytes);
    }
    let image = decode(&file(&[ftyp(b"jph ", &[b"jph "]), good_jp2h(), jp2c()])).unwrap();
    let file_type = &image.jp2.as_ref().expect("metadata").file_type;
    assert_eq!(file_type.brand, *b"jph ");
    assert_eq!(file_type.compatibility, [*b"jph "]);
}

/// The brands that claim neither `jp2 ` nor `jph ` compatibility stay
/// refused: JPX, JPM and MJ2, and a near miss of each code.
#[test]
fn a_jpx_jpm_or_mj2_without_jp2_or_jph_compatibility_is_unsupported() {
    let refused: [(&[u8; 4], &[&[u8; 4]]); 6] = [
        (b"jpx ", &[b"jpx ", b"jpxb"]),
        (b"jpm ", &[b"jpm "]),
        (b"mjp2", &[b"mjp2", b"mj2s"]),
        (b"jph2", &[b"jp2h"]),
        (b"JPH ", &[b"JP2 "]),
        (b"jph\0", &[b"jp2\0"]),
    ];
    for (brand, compatibility) in refused {
        unsupported(
            &file(&[ftyp(brand, compatibility), good_jp2h(), jp2c()]),
            "without `jp2 ` or `jph ` compatibility (a JPX, JPM or MJ2 file",
        );
    }
}

/// A palette in `jp2h` is applied: one channel per `cmap` entry.
#[test]
fn a_palette_box_decodes() {
    let image = decode(&file(&[
        jp2_ftyp(),
        jp2h(&[
            good_ihdr(),
            palette::pclr_box(),
            colr(),
            palette::cmap_box(),
        ]),
        jp2c(),
    ]))
    .expect("a palettized file decodes");
    palette::assert_palette_applied(&image);
}

/// A `pclr` without a `cmap` is ignored (I.5.3.4: both or neither), as
/// OpenJPEG does.
#[test]
fn a_palette_box_without_a_component_mapping_box_is_ignored() {
    let bytes = file(&[
        jp2_ftyp(),
        jp2h(&[good_ihdr(), colr(), palette::pclr_box()]),
        jp2c(),
    ]);
    assert_decodes_like_raw(&bytes);
    assert!(!decode(&bytes).unwrap().jp2.unwrap().palette_applied);
}

/// A channel definition box is applied: file2's layout (components 0, 1, 2
/// are colors 3, 2, 1) comes out in color order.
#[test]
fn a_channel_definition_box_is_applied() {
    let bytes = file(&[
        jp2_ftyp(),
        jp2h(&[good_ihdr(), colr(), channels::reversed()]),
        jp2c(),
    ]);
    channels::assert_reversed(&decode(&bytes).expect("decodes"));
}

/// A box whose length is shorter than its own 8-byte header, for every such
/// length.
#[test]
fn a_box_length_of_1_to_7_is_rejected() {
    for lbox in 2..=7 {
        let bytes = file(&[jp2_ftyp(), header_only(lbox, b"zzzz"), good_jp2h(), jp2c()]);
        file_format(&bytes, "shorter than its 8-byte header");
    }
    // `LBox = 1` announces an `XLBox`; with the file ending first, the input
    // ends inside the box header.
    let mut truncated = file(&[jp2_ftyp(), good_jp2h()]);
    truncated.extend_from_slice(&header_only(1, b"jp2c"));
    truncated.extend_from_slice(&[0, 0, 0]);
    incomplete(&truncated, "inside the 16-byte header of box `jp2c`");
}

#[test]
fn an_xlbox_of_zero_or_past_the_end_is_rejected() {
    for xlbox in [0, 8, 15] {
        let bytes = file(&[
            jp2_ftyp(),
            xl_header_only(xlbox, b"zzzz"),
            good_jp2h(),
            jp2c(),
        ]);
        file_format(&bytes, "shorter than its 16-byte header");
    }
    // One byte longer than the file, and far past it: for any box but the
    // codestream, the input ends inside the box, and nothing is allocated
    // from the length.
    for xlbox in [16 + 4 + 1, 1 << 40, u64::MAX] {
        let mut bytes = file(&[jp2_ftyp(), good_jp2h()]);
        bytes.extend_from_slice(&xl_header_only(xlbox, b"xml "));
        bytes.extend_from_slice(b"<a/>");
        incomplete(
            &bytes,
            &format!("inside box `xml `, which is {xlbox} bytes, after 20"),
        );
    }
}

#[test]
fn a_child_box_overrunning_its_superbox_is_rejected() {
    // The `colr` child claims 100 bytes; `jp2h` holds 22 + 15.
    let mut children = good_ihdr();
    children.extend_from_slice(&header_only(100, b"colr"));
    children.extend_from_slice(&colr()[8..]);
    file_format(
        &file(&[jp2_ftyp(), bx(b"jp2h", &children), jp2c()]),
        "remain in the `jp2h` box",
    );
}

/// OpenJPEG reads a codestream to its end whatever its box length says, so a
/// `jp2c` whose `LBox` or `XLBox` runs past the end of the file is clamped to
/// it and decodes.
#[test]
fn a_jp2c_overrunning_the_file_is_clamped_and_decodes() {
    let claimed = u32::try_from(8 + CODESTREAM.len() + 100).unwrap();
    let mut bytes = file(&[jp2_ftyp(), good_jp2h()]);
    bytes.extend_from_slice(&header_only(claimed, b"jp2c"));
    bytes.extend_from_slice(CODESTREAM);
    assert_decodes_like_raw(&bytes);

    for xlbox in [16 + CODESTREAM.len() as u64 + 1, 1 << 40, u64::MAX] {
        let mut bytes = file(&[jp2_ftyp(), good_jp2h()]);
        bytes.extend_from_slice(&xl_header_only(xlbox, b"jp2c"));
        bytes.extend_from_slice(CODESTREAM);
        assert_decodes_like_raw(&bytes);
    }
}

/// Clamping does not rescue a codestream that is actually cut short: the
/// codestream parser still rejects it.
#[test]
fn a_clamped_jp2c_with_a_truncated_codestream_is_still_rejected() {
    let cut = &CODESTREAM[..CODESTREAM.len() - 40];
    let mut bytes = file(&[jp2_ftyp(), good_jp2h()]);
    bytes.extend_from_slice(&header_only(
        u32::try_from(8 + CODESTREAM.len()).unwrap(),
        b"jp2c",
    ));
    bytes.extend_from_slice(cut);
    assert!(
        matches!(decode(&bytes), Err(Error::Codestream(_))),
        "{:?}",
        decode(&bytes)
    );
}

/// `ihdr` may come anywhere in `jp2h`, as OpenJPEG reads it.
#[test]
fn an_ihdr_after_other_header_boxes_decodes() {
    assert_decodes_like_raw(&file(&[
        jp2_ftyp(),
        jp2h(&[colr(), bx(b"zzzz", b"?"), good_ihdr()]),
        jp2c(),
    ]));
}

/// A second `jp2h` before the codestream is merged into the first, as
/// OpenJPEG does: its `ihdr` is ignored (here it disagrees with SIZ) and its
/// other children are added to the first box's.
#[test]
fn a_second_jp2h_is_merged_into_the_first() {
    let bytes = file(&[
        jp2_ftyp(),
        good_jp2h(),
        jp2h(&[ihdr(1, 1, 1), bx(b"colr", &[1, 0, 0, 0, 0, 0, 17])]),
        jp2c(),
    ]);
    assert_decodes_like_raw(&bytes);
    let parsed = super::parse(&bytes, &crate::WorkLimit::Default).expect("parses");
    assert_eq!(parsed.header.ihdr.width, WIDTH, "the first ihdr wins");
    assert_eq!(parsed.header.colr().count(), 2, "both colr boxes, in order");
    assert_eq!(parsed.header.colr().next().unwrap(), &colr()[8..]);
}

/// A `cdef` is applied wherever OpenJPEG applies it: in a second `jp2h`, or
/// misplaced at the top level after the first `jp2h` (both measured with
/// `opj_decompress` 2.5.0: the channels come out reversed).
#[test]
fn a_cdef_in_a_second_jp2h_or_after_jp2h_is_applied() {
    let cdef = channels::reversed();
    let in_second_jp2h = file(&[
        jp2_ftyp(),
        good_jp2h(),
        jp2h(&[good_ihdr(), cdef.clone()]),
        jp2c(),
    ]);
    channels::assert_reversed(&decode(&in_second_jp2h).expect("decodes"));
    let after_jp2h = file(&[jp2_ftyp(), good_jp2h(), cdef, jp2c()]);
    channels::assert_reversed(&decode(&after_jp2h).expect("decodes"));
}

/// The palette boxes are applied wherever OpenJPEG applies them: in a second
/// `jp2h`, or misplaced at the top level after the first `jp2h` (each shape
/// measured with `opj_decompress` 2.5.0).
#[test]
fn palette_boxes_in_a_second_jp2h_or_after_jp2h_are_applied() {
    let (pclr, cmap) = (palette::pclr_box(), palette::cmap_box());
    let shapes = [
        (
            "both in a second jp2h",
            file(&[
                jp2_ftyp(),
                good_jp2h(),
                jp2h(&[good_ihdr(), pclr.clone(), cmap.clone()]),
                jp2c(),
            ]),
        ),
        (
            "pclr in jp2h, cmap in a second jp2h",
            file(&[
                jp2_ftyp(),
                jp2h(&[good_ihdr(), colr(), pclr.clone()]),
                jp2h(&[good_ihdr(), cmap.clone()]),
                jp2c(),
            ]),
        ),
        (
            "both after jp2h",
            file(&[jp2_ftyp(), good_jp2h(), pclr.clone(), cmap.clone(), jp2c()]),
        ),
        (
            "pclr in jp2h, cmap after it",
            file(&[
                jp2_ftyp(),
                jp2h(&[good_ihdr(), colr(), pclr.clone()]),
                cmap.clone(),
                jp2c(),
            ]),
        ),
    ];
    for (what, bytes) in shapes {
        let image = decode(&bytes).unwrap_or_else(|e| panic!("{what}: {e}"));
        palette::assert_palette_applied(&image);
    }
}

/// Before `jp2h`, OpenJPEG ignores a misplaced header box ("JPEG2000 Header
/// box not read yet ... will be ignored"), so the file decodes as coded.
#[test]
fn header_boxes_misplaced_before_jp2h_are_ignored() {
    let bytes = file(&[
        jp2_ftyp(),
        bx(b"cdef", &[0, 0]),
        bx(b"pclr", &[0; 8]),
        bx(b"cmap", &[0; 4]),
        bx(b"colr", &[1, 0, 0, 0, 0, 0, 17]),
        good_jp2h(),
        jp2c(),
    ]);
    assert_decodes_like_raw(&bytes);
    let parsed = super::parse(&bytes, &crate::WorkLimit::Default).expect("parses");
    assert_eq!(parsed.header.colr().collect::<Vec<_>>(), vec![&colr()[8..]]);
    // Nothing reads them, so the walk keeps no record of them.
    assert!(parsed.other.is_empty());
}

/// `color_specifications` holds every `colr` the header reads, in file
/// order: an ignored `METH` 3 box, the first usable one (which alone sets
/// `color`), one in a second `jp2h` and one misplaced after `jp2h`. A `colr`
/// before `jp2h` or after the codestream is not a header box and is left out.
#[test]
fn every_header_colr_is_reported_in_file_order() {
    let colr_with = |head: [u8; 3], data: &[u8]| bx(b"colr", &[&head[..], data].concat());
    let bytes = file(&[
        jp2_ftyp(),
        colr_with([1, 9, 9], &[0, 0, 0, 18]),
        jp2h(&[
            colr_with([3, 1, 2], &[0xAB]),
            good_ihdr(),
            colr_with([1, 0, 0], &[0, 0, 0, 17]),
        ]),
        jp2h(&[good_ihdr(), colr_with([2, 4, 5], b"icc")]),
        colr_with([1, 6, 7], &[0, 0, 0, 21, 0xFF]),
        jp2c(),
        colr_with([1, 8, 8], &[0, 0, 0, 16]),
    ]);
    assert_decodes_like_raw(&bytes);
    let jp2 = decode(&bytes).unwrap().jp2.unwrap();
    assert_eq!(read_header(&bytes).unwrap().jp2.as_ref(), Some(&jp2));
    assert_eq!(jp2.color, ColorSpace::Grayscale);
    let spec = |[method, precedence, approximation]: [u8; 3], payload: &[u8]| ColorSpecification {
        method,
        precedence,
        approximation,
        payload: crate::Payload::copy_of(payload),
    };
    assert_eq!(
        jp2.color_specifications,
        [
            spec([3, 1, 2], &[0xAB]),
            spec([1, 0, 0], &[0, 0, 0, 17]),
            spec([2, 4, 5], b"icc"),
            spec([1, 6, 7], &[0, 0, 0, 21, 0xFF]),
        ]
    );
}

/// A malformed `cdef` comes before an `ihdr` that disagrees with SIZ and
/// before a codestream fault: its layout is checked as `jp2h` is read, as
/// OpenJPEG does. `opj_decompress` 2.5 gives "Number of channel description
/// is equal to zero in CDEF box." for both files.
#[test]
fn a_malformed_cdef_wins_over_a_header_or_codestream_fault() {
    let with_cdef = |ihdr_box: Vec<u8>, stream: &[u8]| {
        file(&[
            jp2_ftyp(),
            jp2h(&[ihdr_box, colr(), bx(b"cdef", &[0, 0])]),
            bx(b"jp2c", stream),
        ])
    };
    file_format(
        &with_cdef(ihdr(1, 1, 1), CODESTREAM),
        "declares 0 channel definitions",
    );
    file_format(
        &with_cdef(good_ihdr(), b"not a codestream"),
        "declares 0 channel definitions",
    );
}

/// The JP2 box layer's reject matrix: every malformed box shape, mapped to
/// its typed error and the check that raised it.
#[test]
fn reject_matrix_maps_every_malformed_box_shape_to_its_typed_error() {
    let ihdr_payload = good_ihdr()[8..].to_vec();
    let rows: Vec<(&str, Vec<u8>, &str)> = vec![
        (
            "signature box with the wrong contents",
            {
                let mut bytes = minimal();
                bytes[11] = 0x0B;
                bytes
            },
            "signature box",
        ),
        (
            "signature box one byte too long",
            [
                bx(b"jP  ", &[0x0D, 0x0A, 0x87, 0x0A, 0x00]),
                jp2_ftyp(),
                good_jp2h(),
                jp2c(),
            ]
            .concat(),
            "signature box",
        ),
        (
            "ftyp not second",
            file(&[good_jp2h(), jp2_ftyp(), jp2c()]),
            "`ftyp` box must follow the signature, not `jp2h`",
        ),
        (
            "ftyp too short",
            file(&[bx(b"ftyp", b"jp2 "), good_jp2h(), jp2c()]),
            "`ftyp` box holds 4 bytes",
        ),
        (
            "ftyp with a partial compatibility code",
            file(&[bx(b"ftyp", b"jp2 \0\0\0\0jp2 xx"), good_jp2h(), jp2c()]),
            "`ftyp` box holds 14 bytes",
        ),
        (
            "no jp2h (signature, ftyp, jp2c)",
            file(&[jp2_ftyp(), jp2c()]),
            "no `jp2h` header box before its `jp2c`",
        ),
        (
            "jp2c before jp2h",
            file(&[jp2_ftyp(), jp2c(), good_jp2h()]),
            "no `jp2h` header box before its `jp2c`",
        ),
        (
            "empty jp2h",
            file(&[jp2_ftyp(), jp2h(&[]), jp2c()]),
            "`jp2h` box has no `ihdr`",
        ),
        (
            "jp2h without ihdr",
            file(&[jp2_ftyp(), jp2h(&[colr()]), jp2c()]),
            "`jp2h` box has no `ihdr`",
        ),
        (
            "a second jp2h without ihdr",
            file(&[jp2_ftyp(), good_jp2h(), jp2h(&[colr()]), jp2c()]),
            "`jp2h` box has no `ihdr`",
        ),
        (
            "ihdr of 13 bytes",
            file(&[
                jp2_ftyp(),
                jp2h(&[bx(b"ihdr", &ihdr_payload[..13]), colr()]),
                jp2c(),
            ]),
            "`ihdr` box holds 13 bytes",
        ),
        (
            "ihdr of 15 bytes",
            file(&[
                jp2_ftyp(),
                jp2h(&[
                    bx(b"ihdr", &[ihdr_payload.as_slice(), &[0]].concat()),
                    colr(),
                ]),
                jp2c(),
            ]),
            "`ihdr` box holds 15 bytes",
        ),
        (
            "ihdr width differs from SIZ",
            file(&[
                jp2_ftyp(),
                jp2h(&[ihdr(HEIGHT, WIDTH + 1, COMPONENTS), colr()]),
                jp2c(),
            ]),
            "`ihdr` declares a 25x16 image",
        ),
        (
            "ihdr height differs from SIZ",
            file(&[
                jp2_ftyp(),
                jp2h(&[ihdr(HEIGHT - 1, WIDTH, COMPONENTS), colr()]),
                jp2c(),
            ]),
            "`ihdr` declares a 24x15 image",
        ),
        (
            "ihdr NC of 0",
            file(&[jp2_ftyp(), jp2h(&[ihdr(HEIGHT, WIDTH, 0), colr()]), jp2c()]),
            "none may be 0",
        ),
        (
            "ihdr width of 0",
            file(&[
                jp2_ftyp(),
                jp2h(&[ihdr(HEIGHT, 0, COMPONENTS), colr()]),
                jp2c(),
            ]),
            "none may be 0",
        ),
        (
            "ihdr height of 0",
            file(&[
                jp2_ftyp(),
                jp2h(&[ihdr(0, WIDTH, COMPONENTS), colr()]),
                jp2c(),
            ]),
            "none may be 0",
        ),
        (
            "ihdr NC over 16384",
            file(&[
                jp2_ftyp(),
                jp2h(&[ihdr(HEIGHT, WIDTH, 16385), colr()]),
                jp2c(),
            ]),
            "declares 16385 components",
        ),
        (
            "LBox 0 inside jp2h",
            file(&[
                jp2_ftyp(),
                jp2h(&[good_ihdr(), open_box(b"colr", &colr()[8..])]),
                jp2c(),
            ]),
            "has length 0",
        ),
        (
            "LBox 0 on a box that is not last",
            file(&[jp2_ftyp(), open_box(b"xml ", b""), good_jp2h(), jp2c()]),
            "a box of length 0 (to the end of the file) swallowed the rest",
        ),
        (
            "LBox 2..7 after the codestream",
            [minimal(), header_only(5, b"junk")].concat(),
            "after the codestream has length 5",
        ),
        (
            "XLBox below 16 after the codestream",
            [minimal(), xl_header_only(15, b"junk")].concat(),
            "after the codestream has `XLBox` 15",
        ),
        (
            "a jp2h child header cut short",
            file(&[jp2_ftyp(), jp2h(&[good_ihdr(), vec![0, 0, 0, 9]]), jp2c()]),
            "a box header needs 8 bytes but 4 remain in the `jp2h` box",
        ),
    ];
    for (what, bytes, fragment) in rows {
        match decode(&bytes) {
            Err(Error::FileFormat(message)) => assert!(
                message.message().contains(fragment),
                "{what}: expected a message mentioning {fragment:?}, got {message:?}"
            ),
            other => panic!("{what}: expected FileFormat, got {other:?}"),
        }
    }
}

/// Input with neither magic is still the codestream parser's to reject,
/// once it holds a byte from 4 on that is not the signature box's type.
#[test]
fn input_with_neither_magic_is_a_codestream_error() {
    for bytes in [
        &b"not a codestream"[..],
        b"\x00\x00\x00\x0cjQ",
        b"\x01\x00\x00\x00\x00",
        b"\xFF\x4E\x00\x00\x00",
    ] {
        assert!(
            matches!(decode(bytes), Err(Error::Codestream(_))),
            "{bytes:?}"
        );
    }
}

/// A box cut short is still judged on its type once that has arrived: a
/// second box that is not `ftyp`, and a `jp2c` cut inside its `XLBox` with no
/// `jp2h` before it, are the whole file's `FileFormat`.
#[test]
fn a_cut_box_is_judged_on_its_type() {
    let not_ftyp = file(&[xl_header_only(100, b"jp2h")]);
    for length in 20..=not_ftyp.len() {
        file_format(
            &not_ftyp[..length],
            "the `ftyp` box must follow the signature, not `jp2h`",
        );
    }
    let no_jp2h = file(&[jp2_ftyp(), xl_header_only(100, b"jp2c")]);
    let jp2c_at = no_jp2h.len() - 16;
    for length in jp2c_at + 8..no_jp2h.len() {
        file_format(&no_jp2h[..length], "no `jp2h` header box before its `jp2c`");
    }
    // With a `jp2h`, the same cut is only a cut.
    let cut = file(&[jp2_ftyp(), good_jp2h(), header_only(1, b"jp2c")]);
    incomplete(&cut, "inside the 16-byte header of box `jp2c`");
}

/// A file that ends at or inside a top-level box before `jp2c`, or inside
/// the signature, is `Incomplete`: more bytes could still make it whole.
/// Inside a superbox, the same shapes are `FileFormat` (above), since the
/// superbox is whole.
#[test]
fn a_file_cut_before_its_codestream_is_incomplete() {
    let rows: Vec<(&str, Vec<u8>, &str)> = vec![
        (
            "empty input",
            Vec::new(),
            "before the codestream's `SOC` marker",
        ),
        (
            "one signature byte",
            SIGNATURE[..1].to_vec(),
            "inside the JP2 signature box",
        ),
        (
            "signature box cut short",
            SIGNATURE[..6].to_vec(),
            "inside the JP2 signature box",
        ),
        (
            "signature box but its last byte",
            SIGNATURE[..11].to_vec(),
            "inside the JP2 signature box",
        ),
        (
            "signature box alone",
            SIGNATURE.to_vec(),
            "ends after the JP2 signature box",
        ),
        (
            "ftyp header cut short",
            file(&[jp2_ftyp()])[..15].to_vec(),
            "inside a box header, after 3 of its 8 bytes",
        ),
        (
            "neither jp2h nor jp2c",
            file(&[jp2_ftyp()]),
            "before the `jp2c` codestream box",
        ),
        (
            "no jp2c",
            file(&[jp2_ftyp(), good_jp2h()]),
            "before the `jp2c` codestream box",
        ),
        (
            "a box header cut short before jp2c",
            [file(&[jp2_ftyp(), good_jp2h()]), vec![0, 0, 0]].concat(),
            "inside a box header, after 3 of its 8 bytes",
        ),
        (
            "jp2h cut short",
            {
                let whole = file(&[jp2_ftyp(), good_jp2h()]);
                whole[..whole.len() - 1].to_vec()
            },
            "inside box `jp2h`",
        ),
        (
            "jp2c header and one codestream byte",
            [
                file(&[jp2_ftyp(), good_jp2h()]),
                header_only(0, b"jp2c"),
                vec![0xFF],
            ]
            .concat(),
            "before the codestream's `SOC` marker",
        ),
    ];
    for (what, bytes, fragment) in rows {
        match decode(&bytes) {
            Err(Error::Incomplete(message)) => assert!(
                message.message().contains(fragment),
                "{what}: expected a message mentioning {fragment:?}, got {message:?}"
            ),
            other => panic!("{what}: expected Incomplete, got {:?}", other.map(|_| ())),
        }
    }
}

/// Every prefix of a valid file, and every single-byte corruption of its box
/// headers, is a typed result: never a panic.
#[test]
fn truncations_and_header_corruptions_never_panic() {
    let bytes = minimal();
    let codestream_at = bytes.len() - CODESTREAM.len();
    for end in 0..bytes.len() {
        let _ = decode(&bytes[..end]);
    }
    for at in 0..codestream_at {
        for value in [0x00, 0x01, 0x07, 0x0F, 0x80, 0xFF] {
            let mut corrupt = bytes.clone();
            corrupt[at] = value;
            let _ = decode(&corrupt);
        }
    }
}

/// The walk keeps what the later header code reads: the `jp2h` children it
/// reads as raw slices in file order, the other top-level boxes before the
/// codestream that the metadata reports, and the boxes after it.
#[test]
fn the_walk_records_header_boxes_and_the_bytes_around_the_codestream() {
    let trailing = bx(b"xml ", b"<after/>");
    let bytes = file(&[
        jp2_ftyp(),
        bx(b"xml ", b"<before/>"),
        jp2h(&[
            good_ihdr(),
            colr(),
            bx(b"colr", &[3, 0, 0]),
            bx(b"bpcc", &[7, 7, 7]),
            bx(b"res ", &[1, 2]),
            bx(b"zzzz", b"?"),
        ]),
        jp2c(),
        trailing.clone(),
    ]);
    let parsed = super::parse(&bytes, &crate::WorkLimit::Default).expect("parses");
    let header = &parsed.header;
    assert_eq!(
        (
            header.ihdr.height,
            header.ihdr.width,
            header.ihdr.components
        ),
        (HEIGHT, WIDTH, COMPONENTS)
    );
    let first_colr = colr();
    assert_eq!(
        header.colr().collect::<Vec<_>>(),
        vec![&first_colr[8..], &[3, 0, 0][..]]
    );
    assert_eq!(header.bpcc(), vec![&[7, 7, 7][..]]);
    assert_eq!(header.res().collect::<Vec<_>>(), vec![&[1, 2][..]]);
    assert!(
        header.pclr().next().is_none()
            && header.cmap().next().is_none()
            && header.cdef().next().is_none()
    );
    // The unknown `zzzz` is skipped without a record, and the `colr` boxes
    // are recorded apart.
    assert_eq!(header.count(), 2);
    assert!(header.colr_recorded());
    assert_eq!(parsed.codestream, CODESTREAM);
    assert_eq!(parsed.other.len(), 1);
    assert_eq!(parsed.other[0].payload, b"<before/>");
    assert_eq!(parsed.after_codestream.len(), 1);
    let after = parsed.after_codestream.get(0).unwrap();
    assert_eq!(&after.kind, b"xml ");
    assert_eq!(after.payload, b"<after/>");
}

/// Before the codestream the walk keeps a record only of the boxes the
/// metadata reads: the `xml `, `uuid`, `jp2i` and `uinf` boxes and the first
/// `rreq`, in file order. Unknown boxes, JPX boxes, later `rreq` boxes and
/// header boxes misplaced before `jp2h` cost no record, so padding a file
/// with them holds no memory.
#[test]
fn before_the_codestream_only_the_boxes_the_metadata_reads_are_kept() {
    let bytes = file(&[
        jp2_ftyp(),
        bx(b"zzzz", b""),
        bx(b"cdef", &[0, 0]),
        bx(b"xml ", b"<a/>"),
        bx(b"rreq", b"first"),
        bx(b"jpch", b""),
        bx(b"uuid", &[7; 16]),
        bx(b"rreq", b"second"),
        bx(b"jp2i", b"ipr"),
        bx(b"uinf", b""),
        good_jp2h(),
        bx(b"zzzz", b""),
        bx(b"xml ", b"<b/>"),
        jp2c(),
    ]);
    let parsed = super::parse(&bytes, &crate::WorkLimit::Default).expect("parses");
    let kept: Vec<_> = parsed
        .other
        .iter()
        .map(|item| (item.kind, item.payload))
        .collect();
    assert_eq!(
        kept,
        [
            (*b"xml ", &b"<a/>"[..]),
            (*b"rreq", b"first"),
            (*b"uuid", &[7; 16]),
            (*b"jp2i", b"ipr"),
            (*b"uinf", b""),
            (*b"xml ", b"<b/>"),
        ]
    );
}

/// The boxes after the codestream are held once when the two walks after it
/// start at the same byte, and walked again only for a `jp2c` box longer
/// than its codestream, whose padding the second walk skips. Then only the
/// walk the metadata reads, the second, holds the `xml ` box. A whole box
/// of a type no reader reads there, such as `zzzz`, is not held.
#[test]
fn the_boxes_after_the_codestream_are_held_once() {
    let trailing = [bx(b"xml ", b"<after/>"), bx(b"zzzz", b"")].concat();
    let exact = [file(&[jp2_ftyp(), good_jp2h(), jp2c()]), trailing.clone()].concat();
    let parsed = super::parse(&exact, &crate::WorkLimit::Default).expect("parses");
    assert!(parsed.after_box.is_none(), "a second copy of the boxes");
    assert_eq!(parsed.after_box().len(), 1);
    assert_eq!(parsed.after_box().get(0).unwrap().payload, b"<after/>");

    let padded = [
        file(&[
            jp2_ftyp(),
            good_jp2h(),
            bx(b"jp2c", &[CODESTREAM, &[0; 8]].concat()),
        ]),
        trailing,
    ]
    .concat();
    let parsed = super::parse(&padded, &crate::WorkLimit::Default).expect("parses");
    let after_box = parsed.after_box.as_ref().expect("a walk past the box");
    assert_eq!(after_box.len(), 1);
    assert_eq!(after_box.get(0).unwrap().payload, b"<after/>");
    // The zeros inside the box read as one box running to the end, which
    // is all the walk after the codestream holds.
    assert_eq!(parsed.after_codestream.len(), 1);
    assert_eq!(&parsed.after_codestream.get(0).unwrap().kind, b"\0\0\0\0");
}

/// `ihdr.NC` is not held to `Csiz`: the codestream decides the image, as in
/// OpenJPEG 2.5.0 (#164, 2026-11-01). Measured: `opj_decompress`
/// decodes a one-component codestream under an `ihdr` with `NC` 2 or 9. A
/// `bpcc` is still held to `NC`, so it must hold `NC` bytes, not `Csiz`.
#[test]
fn an_ihdr_component_count_unlike_csiz_decodes() {
    for nc in [1, 2, 4, 9, 16384] {
        let bytes = file(&[jp2_ftyp(), jp2h(&[ihdr(HEIGHT, WIDTH, nc), colr()]), jp2c()]);
        assert_decodes_like_raw(&bytes);
        let header = read_header(&bytes).unwrap_or_else(|e| panic!("NC {nc}: {e}"));
        assert_eq!(header.components.len(), usize::from(COMPONENTS), "NC {nc}");
    }
    let with_bpcc = |nc: u16, bytes: usize| {
        file(&[
            jp2_ftyp(),
            jp2h(&[
                ihdr(HEIGHT, WIDTH, nc),
                bx(b"bpcc", &vec![7; bytes]),
                colr(),
            ]),
            jp2c(),
        ])
    };
    assert_decodes_like_raw(&with_bpcc(4, 4));
    file_format(&with_bpcc(4, 3), "a `bpcc` box holds 3 bytes");
}

/// A file with a wrong `ihdr` width and a truncated codestream reports the
/// box fault: `ihdr` is held to SIZ before any tile-part is read, as
/// OpenJPEG does ("Error with SIZ marker: IHDR w(769) h(512) vs. SIZ w(768)
/// h(512)" on file1 cut to 20000 bytes). Header faults found by the channel
/// plans come before tile faults too.
#[test]
fn a_header_fault_wins_over_a_truncated_codestream() {
    let truncated = &CODESTREAM[..CODESTREAM.len() - 40];
    assert!(matches!(decode(truncated), Err(Error::Codestream(_))));
    let with = |children: &[Vec<u8>], wide: bool| {
        let width = if wide { WIDTH + 1 } else { WIDTH };
        let mut all = vec![ihdr(HEIGHT, width, COMPONENTS), colr()];
        all.extend_from_slice(children);
        file(&[jp2_ftyp(), jp2h(&all), bx(b"jp2c", truncated)])
    };
    file_format(&with(&[], true), "`ihdr` declares a 25x16 image");
    file_format(
        &with(&[bx(b"cmap", &[0, 0, 1, 0])], false),
        "a `cmap` box but no `pclr` box",
    );
    file_format(
        &with(&[bx(b"cdef", &[0, 0])], false),
        "declares 0 channel definitions",
    );
    // With no header fault, the truncation is what is reported.
    assert!(matches!(
        decode(&with(&[], false)),
        Err(Error::Codestream(_))
    ));
}

fn res_box(children: &[Vec<u8>]) -> Vec<u8> {
    bx(b"res ", &children.concat())
}

fn res_payload(v: (u16, u16, i8), h: (u16, u16, i8)) -> Vec<u8> {
    let mut out = Vec::new();
    for value in [v.0, v.1, h.0, h.1] {
        out.extend_from_slice(&value.to_be_bytes());
    }
    out.extend_from_slice(&[v.2 as u8, h.2 as u8]);
    out
}

fn ratio(numerator: u16, denominator: u16, exponent: i8) -> Ratio {
    Ratio {
        numerator,
        denominator,
        exponent,
    }
}

/// `resc` and `resd` are read from `res ` as four `u16` and two `i8`: the
/// vertical ratio first, the exponents last.
#[test]
fn the_resolution_box_is_read() {
    let resc = res_payload((10000, 254, 0), (3, 4, -2));
    let resd = res_payload((12901, 32768, 4), (1, 2, 127));
    let bytes = file(&[
        jp2_ftyp(),
        jp2h(&[
            good_ihdr(),
            colr(),
            res_box(&[bx(b"resc", &resc), bx(b"resd", &resd)]),
        ]),
        jp2c(),
    ]);
    assert_decodes_like_raw(&bytes);
    let want = Resolution {
        capture: Some(Res {
            vertical: ratio(10000, 254, 0),
            horizontal: ratio(3, 4, -2),
        }),
        display: Some(Res {
            vertical: ratio(12901, 32768, 4),
            horizontal: ratio(1, 2, 127),
        }),
    };
    assert_eq!(decode(&bytes).unwrap().jp2.unwrap().resolution, want);
    assert_eq!(read_header(&bytes).unwrap().jp2.unwrap().resolution, want);
}

#[test]
fn a_ratio_converts_to_grid_points_per_meter() {
    assert_eq!(ratio(3, 4, 2).grid_points_per_meter(), Some(75.0));
    assert_eq!(ratio(5, 1, -1).grid_points_per_meter(), Some(0.5));
    assert_eq!(ratio(1, 0, 0).grid_points_per_meter(), None);
}

/// OpenJPEG 2.5.0 does not read `res `, so no shape of it fails there: every
/// one below was built and decoded with `opj_decompress`. Here they decode
/// too, and a malformed `resc` or `resd` is reported as absent. The first
/// well-formed box of each kind counts.
#[test]
fn a_malformed_resolution_box_never_fails_a_decode() {
    let good = res_payload((10000, 254, 0), (10000, 254, 0));
    let capture = |v| {
        Some(Res {
            vertical: v,
            horizontal: v,
        })
    };
    let dpi = capture(ratio(10000, 254, 0));
    let cases: Vec<(&str, Vec<u8>, Resolution)> = vec![
        ("empty res", res_box(&[]), Resolution::default()),
        (
            "garbage in res",
            bx(b"res ", &[1, 2, 3]),
            Resolution::default(),
        ),
        (
            "resc of 9 bytes",
            res_box(&[bx(b"resc", &good[..9])]),
            Resolution::default(),
        ),
        (
            "resc of 11 bytes",
            res_box(&[bx(b"resc", &[good.as_slice(), &[0]].concat())]),
            Resolution::default(),
        ),
        (
            "empty resd",
            res_box(&[bx(b"resd", &[])]),
            Resolution::default(),
        ),
        (
            "a child with LBox 3",
            bx(b"res ", &[header_only(3, b"resc"), good.clone()].concat()),
            Resolution::default(),
        ),
        (
            "a child past the end of res",
            bx(b"res ", &[header_only(200, b"resc"), good.clone()].concat()),
            Resolution::default(),
        ),
        (
            "a zero denominator",
            res_box(&[bx(b"resc", &res_payload((1, 0, 0), (1, 0, 0)))]),
            Resolution {
                capture: capture(ratio(1, 0, 0)),
                display: None,
            },
        ),
        (
            "a good resc before a broken child",
            res_box(&[bx(b"resc", &good), header_only(3, b"resd")]),
            Resolution {
                capture: dpi,
                display: None,
            },
        ),
        (
            "a short resc, then a good one",
            res_box(&[bx(b"resc", &good[..4]), bx(b"resc", &good)]),
            Resolution {
                capture: dpi,
                display: None,
            },
        ),
        (
            "two good resc: the first counts",
            res_box(&[
                bx(b"resc", &good),
                bx(b"resc", &res_payload((1, 1, 1), (1, 1, 1))),
            ]),
            Resolution {
                capture: dpi,
                display: None,
            },
        ),
        (
            "an unknown child",
            res_box(&[bx(b"zzzz", b"?"), bx(b"resd", &good)]),
            Resolution {
                capture: None,
                display: dpi,
            },
        ),
    ];
    for (what, res, want) in cases {
        let bytes = file(&[jp2_ftyp(), jp2h(&[good_ihdr(), colr(), res]), jp2c()]);
        let image = decode(&bytes).unwrap_or_else(|e| panic!("{what}: {e}"));
        assert_eq!(image.jp2.unwrap().resolution, want, "{what}");
    }
}

/// A `res ` box outside `jp2h` is not read (I.5.3.7 puts it inside).
#[test]
fn a_resolution_box_at_the_top_level_is_not_read() {
    let res = res_box(&[bx(b"resc", &res_payload((10000, 254, 0), (10000, 254, 0)))]);
    let bytes = file(&[jp2_ftyp(), good_jp2h(), res, jp2c()]);
    assert_eq!(
        decode(&bytes).unwrap().jp2.unwrap().resolution,
        Resolution::default()
    );
}

/// Every top-level `xml ` and `uuid` box comes back verbatim in file order,
/// before and after the codestream. Ones nested in a skipped superbox
/// (`asoc`), or inside `jp2h`, are not top-level and are not collected. A
/// `uuid` shorter than its identifier is skipped (OpenJPEG decodes such a
/// file; measured with `opj_decompress`).
#[test]
fn xml_and_uuid_boxes_are_passed_through_in_file_order() {
    let id: [u8; 16] = core::array::from_fn(|i| i as u8);
    let other_id = [0xAB; 16];
    let bytes = file(&[
        jp2_ftyp(),
        bx(b"xml ", b"<one/>"),
        bx(b"uuid", &[id.as_slice(), b"first"].concat()),
        bx(b"uuid", b"too short"),
        bx(b"rreq", &[1, 0x80, 0, 0]),
        bx(b"asoc", &bx(b"xml ", b"<nested/>")),
        jp2h(&[good_ihdr(), colr(), bx(b"xml ", b"<in jp2h/>")]),
        xl_box(b"xml ", b"<two/>"),
        jp2c(),
        bx(b"uuid", &other_id),
        bx(b"xml ", b"<three/>"),
    ]);
    assert_decodes_like_raw(&bytes);
    let metadata = decode(&bytes).unwrap().jp2.unwrap();
    assert_eq!(
        metadata
            .xml
            .iter()
            .map(|x| &x.payload[..])
            .collect::<Vec<_>>(),
        [&b"<one/>"[..], b"<two/>", b"<three/>"]
    );
    assert_eq!(
        metadata.uuid,
        vec![
            UuidBox {
                id,
                payload: crate::Payload::copy_of(b"first"),
            },
            UuidBox {
                id: other_id,
                payload: crate::Payload::copy_of(&[]),
            },
        ]
    );
    assert_eq!(read_header(&bytes).unwrap().jp2, Some(metadata));
}

/// After the codestream, the boxes are collected as far as OpenJPEG's walk
/// there goes, and collecting them never fails a decode it accepts: a box
/// past the end of the file or a second `jp2c` ends the walk, and a box of
/// `LBox` 0 runs to the end of the file.
#[test]
fn boxes_after_the_codestream_are_collected_as_far_as_the_walk_goes() {
    let xml = |text: &[u8]| bx(b"xml ", text);
    let tails: Vec<(&str, Vec<u8>, usize)> = vec![
        ("two xml", [xml(b"<a/>"), xml(b"<b/>")].concat(), 2),
        (
            "an xml past the end of the file",
            [xml(b"<a/>"), header_only(100, b"xml ")].concat(),
            1,
        ),
        (
            "an open-ended xml",
            [xml(b"<a/>"), open_box(b"xml ", b"<b/>")].concat(),
            2,
        ),
        (
            "after a second jp2c",
            [xml(b"<a/>"), bx(b"jp2c", b"zz"), xml(b"<b/>")].concat(),
            1,
        ),
        (
            "three stray bytes",
            [xml(b"<a/>"), vec![0, 0, 0]].concat(),
            1,
        ),
    ];
    for (what, tail, count) in tails {
        let bytes = [minimal(), tail].concat();
        let image = decode(&bytes).unwrap_or_else(|e| panic!("{what}: {e}"));
        assert_eq!(image.jp2.unwrap().xml.len(), count, "{what}");
    }
}

/// `read_header` stops at the codestream's first `SOT` marker: a file cut
/// right after it has the same header as the whole file. Cut before the
/// marker, the main header is unterminated, which OpenJPEG also refuses
/// ("Stream too short").
#[test]
fn read_header_reads_no_tile_data() {
    let sot = CODESTREAM
        .windows(2)
        .position(|w| w == [0xFF, 0x90])
        .expect("the fixture has a tile-part");
    let whole = read_header(&minimal()).expect("header");
    let jp2c_at = minimal().len() - CODESTREAM.len();
    for cut in [sot + 2, sot + 6, sot + 20, CODESTREAM.len() - 1] {
        let bytes = file(&[jp2_ftyp(), good_jp2h(), bx(b"jp2c", &CODESTREAM[..cut])]);
        assert_eq!(
            crate::error::keyed(read_header(&bytes)),
            Ok(whole.clone()),
            "cut at {cut}"
        );
        assert!(decode(&bytes).is_err(), "cut at {cut}");
        // Clamped `jp2c` and raw codestream alike.
        let clamped = &minimal()[..jp2c_at + cut];
        assert_eq!(
            crate::error::keyed(read_header(clamped)),
            Ok(whole.clone()),
            "clamped at {cut}"
        );
        let raw = read_header(&CODESTREAM[..cut]).expect("raw header");
        assert_eq!(
            (raw.width, raw.height, &raw.components),
            (whole.width, whole.height, &whole.components)
        );
    }
    assert!(matches!(
        read_header(&CODESTREAM[..sot]),
        Err(Error::Incomplete(_))
    ));
}

/// Without a `cdef`, the first N channels are colors 1..=N, N from the
/// color space, and every channel past them is unspecified (I.5.3.6).
#[test]
fn default_labels_stop_at_the_color_spaces_count() {
    let icc = |space: &[u8; 4]| {
        let mut profile = vec![0u8; 128];
        profile[16..20].copy_from_slice(space);
        ColorSpace::RestrictedIcc(crate::Payload::copy_of(&profile))
    };
    // Every enumerated value with a color count (ISO/IEC 15444-2 Table M.25),
    // so dropping one arm fails here; 16, 17 and 18 arrive as their own
    // `ColorSpace` variants.
    let enumerated = [
        (0, 1),
        (1, 3),
        (3, 3),
        (4, 3),
        (9, 3),
        (11, 3),
        (12, 4),
        (13, 4),
        (14, 3),
        (15, 1),
        (19, 3),
        (20, 3),
        (21, 3),
        (22, 3),
        (23, 3),
        (24, 3),
    ];
    let mut cases = vec![
        (ColorSpace::Srgb, 3),
        (ColorSpace::Sycc, 3),
        (ColorSpace::Grayscale, 1),
        (icc(b"GRAY"), 1),
        (icc(b"RGB "), 3),
        (icc(b"YCbr"), 3),
        (icc(b"CMYK"), 4),
        (icc(b"2CLR"), 2),
        (icc(b"5CLR"), 5),
        (icc(b"9CLR"), 9),
        (icc(b"ACLR"), 10),
        (icc(b"FCLR"), 15),
    ];
    cases.extend(
        enumerated
            .iter()
            .map(|&(value, n)| (ColorSpace::Enumerated(value), n)),
    );
    for (space, colors) in cases {
        let labels = super::color_channels(6, &space).unwrap();
        for (i, label) in labels.iter().enumerate() {
            let want = if i < colors {
                (ChannelType::Color, Association::Color(i as u16 + 1))
            } else {
                (ChannelType::Unspecified, Association::None)
            };
            assert_eq!(
                (label.kind, label.association),
                want,
                "{space:?} channel {i}"
            );
        }
    }
    // The counts themselves, where a count of six or more would look like
    // `None` through six labels.
    for (space, want) in [
        (icc(b"9CLR"), Some(9)),
        (icc(b"ACLR"), Some(10)),
        (icc(b"FCLR"), Some(15)),
        (icc(b"aCLR"), None),
        (icc(b"fCLR"), None),
        (icc(b"GCLR"), None),
        (icc(b"0CLR"), None),
        (icc(b"1CLR"), None),
    ] {
        assert_eq!(super::color_count(&space), want, "{space:?}");
    }
    // A space whose color count is not known keeps every channel a color.
    for space in [
        ColorSpace::Unknown,
        ColorSpace::Enumerated(2),
        ColorSpace::Enumerated(5),
        ColorSpace::Enumerated(10),
        ColorSpace::Enumerated(25),
        ColorSpace::Enumerated(99),
        ColorSpace::RestrictedIcc(crate::Payload::copy_of(&[])),
        // `nCLR` is 2 to 15 colors, upper-case: these are not signatures.
        icc(b"0CLR"),
        icc(b"1CLR"),
        icc(b"aCLR"),
        icc(b"fCLR"),
        icc(b"GCLR"),
    ] {
        let labels = super::color_channels(6, &space).unwrap();
        assert!(
            labels.iter().all(|l| l.kind == ChannelType::Color),
            "{space:?}"
        );
    }
}

/// The records of the header boxes, those of every `jp2h` and those
/// misplaced at the top level after the first, are made once: the walks
/// keep them, and a later parse of the same input checks the boxes and
/// shares them. A parse whose walks are let go keeps none.
#[test]
fn the_walks_keep_the_header_box_records_once() {
    use super::{Walks, parse_boxes_in, parse_boxes_kept};
    let bytes = file(&[
        jp2_ftyp(),
        bx(b"bpcc", &[7]),
        jp2h(&[bx(b"res ", &[1, 2]), good_ihdr(), colr(), bx(b"zzzz", b"?")]),
        bx(b"colr", &[3, 0, 0]),
        bx(b"xml ", b"<a/>"),
        jp2h(&[good_ihdr(), bx(b"bpcc", &[7, 7, 7])]),
        bx(b"cdef", &[0, 1, 0, 0, 0, 0, 0, 1]),
        jp2c(),
    ]);
    let work = crate::WorkLimit::default();
    let mut walks = Walks::default();
    let first = parse_boxes_kept(&bytes, &work, &mut walks).expect("parses");
    // `res `, the second `jp2h`'s `bpcc` and the misplaced `cdef`; the
    // `bpcc` before the `jp2h` is not read, and the `colr` boxes are not
    // kept here: the walks keep the metadata's list of them.
    let records = walks.header.clone().expect("the records are kept");
    assert_eq!(records.len(), 3);
    assert!(records.shared_by(&first.header));
    assert_eq!(first.header.ihdr_at, 1);
    // The `colr` boxes are read, in file order, from their own list.
    let inside = colr();
    let colrs: Vec<&[u8]> = vec![&inside[8..], &[3, 0, 0]];
    assert_eq!(first.header.colr().collect::<Vec<_>>(), colrs);
    let shown = format!("{:?}", first.header);
    // The first read whose palette, `cmap` and `cdef` pass builds the
    // metadata's lists of the boxes before the codestream, `colr` included,
    // so a later parse takes what the walk read and records no `colr`; what
    // it reads of them is the same.
    assert!(walks.before.is_none());
    let kept = walks.reported(&first);
    let fault = kept
        .layout_fault
        .expect("the walks keep what the walk read");
    super::box_layout(&first, kept.lists, kept.before, fault, true).expect("the layout passes");
    walks.give_back(first);
    assert!(
        walks
            .before
            .as_ref()
            .is_some_and(|lists| lists.colr.is_some())
    );
    for _ in 0..2 {
        let again = parse_boxes_kept(&bytes, &work, &mut walks).expect("parses");
        assert!(records.shared_by(&again.header));
        assert_eq!(again.header.colr().count(), 0);
        assert_eq!(format!("{:?}", again.header), shown);
        walks.give_back(again);
    }

    let mut walks = Walks::default();
    let once = parse_boxes_in(&bytes, &work, &mut walks, false).expect("parses");
    assert!(walks.header.is_none());
    assert_eq!(format!("{:?}", once.header), shown);
}

/// The records are held in blocks of 64: every record of two full blocks
/// and a partial one is read back in order, from the walk that made them
/// and from a later one that takes them.
#[test]
fn header_box_records_past_a_block_are_read_back_in_order() {
    use super::{Walks, parse_boxes_kept};
    let work = crate::WorkLimit::default();
    // 130 `pclr` boxes, each with its own payload: the one in `jp2h` and
    // 129 misplaced after it. The walk does not read them.
    let payload = |n: u16| [&[3, 0, 0][..], &n.to_be_bytes()].concat();
    let mut boxes = vec![jp2_ftyp(), jp2h(&[good_ihdr(), bx(b"pclr", &payload(0))])];
    boxes.extend((1..130).map(|n| bx(b"pclr", &payload(n))));
    boxes.push(jp2c());
    let bytes = file(&boxes);
    let expected: Vec<Vec<u8>> = (0..130).map(payload).collect();
    let mut walks = Walks::default();
    let first = parse_boxes_kept(&bytes, &work, &mut walks).expect("parses");
    assert_eq!(first.header.pclr().collect::<Vec<_>>(), expected);
    assert_eq!(
        walks.header.as_ref().map(|records| records.len()),
        Some(130)
    );
    let later = parse_boxes_kept(&bytes, &work, &mut walks).expect("parses");
    assert!(
        walks
            .header
            .as_ref()
            .is_some_and(|records| records.shared_by(&later.header))
    );
    assert_eq!(later.header.pclr().collect::<Vec<_>>(), expected);
}

/// The `colr` boxes are recorded apart from the other header boxes, in
/// blocks of 64 too, and never kept with them: every `colr` of two full
/// blocks and a partial one is read back in order, from each walk that
/// records them. While the walks hold the metadata's list of them, a walk
/// records none, and what it reads of them is the same.
#[test]
fn colr_boxes_are_recorded_apart_and_not_kept() {
    use super::{Lists, Walks, parse_boxes, parse_boxes_kept};
    let work = crate::WorkLimit::default();
    // 130 `colr` boxes, each with its own payload: the one in `jp2h` and
    // 129 misplaced after it, of a `METH` no reader uses, then one an
    // enumerated sRGB, which is the color space the file declares.
    let payload = |n: u16| [&[3, 0, 0][..], &n.to_be_bytes()].concat();
    let mut boxes = vec![jp2_ftyp(), jp2h(&[good_ihdr(), bx(b"colr", &payload(0))])];
    boxes.extend((1..130).map(|n| bx(b"colr", &payload(n))));
    boxes.push(colr());
    boxes.push(jp2c());
    let bytes = file(&boxes);
    let mut expected: Vec<Vec<u8>> = (0..130).map(payload).collect();
    expected.push(colr()[8..].to_vec());
    let once = parse_boxes(&bytes, &work).expect("parses");
    assert_eq!(once.header.colr().collect::<Vec<_>>(), expected);
    assert!(once.header.colr_recorded() && once.header.has_color());
    assert_eq!(once.color, super::color::Declared::Space(ColorSpace::Srgb));
    assert_eq!(once.header.count(), 0);

    let mut walks = Walks::default();
    let first = parse_boxes_kept(&bytes, &work, &mut walks).expect("parses");
    assert_eq!(first.header.colr().collect::<Vec<_>>(), expected);
    assert_eq!(
        walks.header.as_ref().map(|records| records.len()),
        Some(0),
        "no `colr` is kept with the header box records"
    );
    walks.give_back(first);
    // What the metadata's first read keeps (`Walks::before`): a later walk
    // then records no `colr`, and reads them the same.
    walks.before = Some(Lists::default());
    let later = parse_boxes_kept(&bytes, &work, &mut walks).expect("parses");
    assert_eq!(later.header.colr().count(), 0);
    assert!(!later.header.colr_recorded());
    assert!(later.header.has_color());
    assert_eq!(later.color, once.color);
    assert_eq!(format!("{:?}", later.header), format!("{:?}", once.header));
    // Such a header cannot build the metadata's list: it is refused, not
    // read as a file with no `colr`.
    assert!(matches!(
        super::read_before(&later, &mut Lists::default()),
        Err(Error::Inconsistent(_))
    ));
    assert!(super::read_before(&once, &mut Lists::default()).is_ok());
}

/// What the walk reads of the `colr` boxes as it meets them
/// ([`super::color::ColrScan`]) is what reading the recorded boxes in turn
/// gives, for every sequence of up to three boxes of each shape: the color
/// space, the error and whether a box has `METH` 1 or 2.
#[test]
fn the_colr_scan_reads_the_boxes_as_their_records_do() {
    use super::color::{Declared, parse_usable};
    use super::header::{Jp2Header, Record};
    // The rule the walk applies, over the recorded boxes.
    fn recorded<'a>(boxes: &[&'a [u8]]) -> crate::Result<Declared<'a>> {
        let mut first = None;
        for payload in boxes {
            if payload.len() < 3 {
                return Err(Error::file_format(format!(
                    "a `colr` box holds {} bytes; it needs at least 3 (`METH`, `PREC`, `APPROX`)",
                    payload.len()
                )));
            }
            if first.is_none() {
                first = parse_usable(payload)?;
            }
        }
        Ok(first.unwrap_or(Declared::Space(ColorSpace::Unknown)))
    }
    let shapes: [&[u8]; 9] = [
        &[],
        &[1, 0],
        &[3, 0, 0],
        &[1, 0, 0, 0, 0],
        &[1, 0, 0, 0, 0, 0, 16],
        &[1, 0, 0, 0, 0, 0, 17],
        &[2, 0, 0],
        &[2, 0, 0, 9],
        &[2, 0, 0, 8, 7],
    ];
    let mut sequences: Vec<Vec<&[u8]>> = vec![vec![]];
    for _ in 0..3 {
        let longer: Vec<Vec<&[u8]>> = sequences
            .iter()
            .filter(|s| s.len() == sequences.last().map_or(0, Vec::len))
            .flat_map(|s| {
                shapes.iter().map(move |shape| {
                    let mut next = s.clone();
                    next.push(*shape);
                    next
                })
            })
            .collect();
        sequences.extend(longer);
    }
    assert_eq!(sequences.len(), 1 + 9 + 81 + 729);
    for boxes in &sequences {
        let want = recorded(boxes);
        let any = boxes.iter().any(|b| matches!(b.first(), Some(1 | 2)));
        // The boxes in a `jp2h`, read by a walk that records them and by one
        // that does not.
        let mut payload = good_ihdr();
        for colr in boxes {
            payload.extend(bx(b"colr", colr));
        }
        for record in [Record::ALL, Record::NONE] {
            let header = Jp2Header::parse(&payload, 0, &payload, record).expect("reads");
            let got = super::color::read(&header);
            assert_eq!(format!("{got:?}"), format!("{want:?}"), "{boxes:?}");
            assert_eq!(header.has_color(), any, "{boxes:?}");
            assert_eq!(header.color().count(), boxes.len());
            assert_eq!(
                header.colr().count(),
                if record.colr { boxes.len() } else { 0 }
            );
        }
    }
}

/// Records kept for a longer input than the one a header reads are refused
/// as an internal inconsistency, never read past that input; within it they
/// are taken and shared.
#[test]
fn header_box_records_past_the_input_are_refused() {
    use super::{Walks, parse_boxes_kept};
    let work = crate::WorkLimit::default();
    let long = file(&[
        jp2_ftyp(),
        jp2h(&[good_ihdr(), colr()]),
        // Longer than the codestream, so the `cdef` ends past the short file.
        bx(b"xml ", &vec![0; CODESTREAM.len() + 100]),
        bx(b"cdef", &[0, 0]),
        jp2c(),
    ]);
    let mut walks = Walks::default();
    parse_boxes_kept(&long, &work, &mut walks).expect("parses");
    let records = walks.header.clone().expect("the records are kept");
    let short = file(&[jp2_ftyp(), jp2h(&[good_ihdr(), colr()]), jp2c()]);
    let mut header = super::parse(&short, &work).expect("parses").header;
    assert!(matches!(
        header.adopt(&records),
        Err(Error::Inconsistent(_))
    ));
    let mut header = super::parse(&long, &work).expect("parses").header;
    header.adopt(&records).expect("within the input");
    assert!(records.shared_by(&header));
}

/// Records kept for another `jp2c` start are not taken, even where the
/// walks hold no lists of the boxes before the codestream: the boxes are
/// walked and recorded again.
#[test]
fn header_box_records_kept_for_another_codestream_start_are_made_again() {
    use super::{Walks, parse_boxes, parse_boxes_kept};
    let work = crate::WorkLimit::default();
    let mut kept = Walks::default();
    let short = file(&[jp2_ftyp(), good_jp2h(), jp2c()]);
    parse_boxes_kept(&short, &work, &mut kept).expect("parses");
    let mut walks = Walks {
        header: kept.header.take(),
        ..Walks::default()
    };
    assert!(walks.header.is_some() && walks.before.is_none());
    let long = file(&[
        jp2_ftyp(),
        good_jp2h(),
        bx(b"colr", &[3, 0, 0]),
        bx(b"xml ", &[0; 64]),
        jp2c(),
    ]);
    let walked = parse_boxes_kept(&long, &work, &mut walks).expect("parses");
    let once = parse_boxes(&long, &work).expect("parses");
    assert_eq!(format!("{:?}", walked.header), format!("{:?}", once.header));
    assert_eq!(
        walked.header.colr().count(),
        2,
        "the misplaced `colr` is recorded"
    );
}

/// The walks [`super::parse_boxes_kept`] keeps are for one `jp2c` box at
/// one offset of an input that only grows. Kept over an input that breaks
/// that in a way their key shows, they start again: a `jp2c` box that
/// starts elsewhere in a longer file, and a shorter file, each give what a
/// parse from the start gives. Each parse hands back what it was lent, as
/// a header read does.
#[test]
fn the_walks_kept_past_the_boxes_start_again_for_another_codestream() {
    use super::{Walks, parse_boxes, parse_boxes_kept};
    let siz = synth::siz_body([16, 8, 0, 0, 8, 8, 0, 0], &[[7, 1, 1]]);
    let codestream = |parts: u8| {
        let mut out = [
            vec![0xFF, 0x4F],
            synth::seg(0xFF51, &siz),
            synth::seg(0xFF52, &synth::cod_body(1, 0, 0, 0)),
            synth::seg(0xFF5C, &synth::qcd_none_body(0, &[8])),
        ]
        .concat();
        for tile in 0..2 {
            for part in 0..parts {
                // Data that reads as an 8-byte `free` box.
                out.extend(synth::tile_part(tile, part, parts, &[], b"\0\0\0\x08free"));
            }
        }
        out.extend_from_slice(&[0xFF, 0xD9]);
        out
    };
    let file = |before: &[Vec<u8>], codestream: &[u8], after: &[u8]| {
        let mut out = synth::jp2_file(
            &[
                synth::ihdr_for(codestream),
                synth::bx(b"colr", &synth::colr_enum(17)),
            ],
            before,
            codestream,
            &[],
        );
        out.extend_from_slice(after);
        out
    };
    let xml = synth::bx(b"xml ", b"<a/>");
    // Kept at the `EOC` of three tile-parts a tile: the walk is past
    // where the codestream of one tile-part a tile ends.
    let first = file(&[], &codestream(3), &xml);
    let pairs = [
        // The box starts 12 bytes on, in a longer file.
        file(
            &[synth::bx(b"free", &[0; 4])],
            &codestream(1),
            &[&xml[..], &[0; 200]].concat(),
        ),
        // A shorter file.
        file(&[], &codestream(1), &xml),
        // A box the metadata reports before the codestream, which moves
        // the box 12 bytes on.
        file(std::slice::from_ref(&xml), &codestream(1), &xml),
    ];
    let work = crate::WorkLimit::default();
    for (index, then) in pairs.iter().enumerate() {
        assert_ne!(then.len(), first.len());
        let mut walks = Walks::default();
        let parsed = parse_boxes_kept(&first, &work, &mut walks).expect("parses");
        walks.give_back(parsed);
        // As a header read leaves them: the walk before the codestream then
        // only counts the boxes it reports, unless the box moved.
        walks.before = Some(super::Lists::default());
        assert_eq!(
            format!("{:?}", parse_boxes_kept(then, &work, &mut walks)),
            format!("{:?}", parse_boxes(then, &work)),
            "pair {index}"
        );
    }
    // A `jp2c` box that ends inside its codestream, before the last
    // tile-part's data, read cut at each byte from the box's end and then
    // whole: while the `EOC` is out, the walk after the codestream starts
    // where the box ends and steps over that data as a `free` box, and once
    // it is in, where the codestream ends, so it starts again.
    let whole = codestream(3);
    let cut = whole.len() - 10;
    let short = [file(&[], &whole[..cut], &whole[cut..]), xml.clone()].concat();
    let box_end = short.len() - xml.len() - (whole.len() - cut);
    let fresh = format!("{:?}", parse_boxes(&short, &work));
    for end in box_end..short.len() {
        let mut walks = Walks::default();
        if let Ok(parsed) = parse_boxes_kept(&short[..end], &work, &mut walks) {
            walks.give_back(parsed);
        }
        let kept = parse_boxes_kept(&short, &work, &mut walks);
        assert_eq!(format!("{kept:?}"), fresh, "cut at {end}");
    }
}

/// What the walks keep of the walk before the codestream holds only for the
/// bytes before the `jp2c` box it was read from. Kept over a file of the
/// same layout whose bytes there differ, the walk starts again, and a fault
/// kept from the first file is not given for the second. Each pair, in
/// both orders, reads what a parse from the start reads of those boxes.
#[test]
fn the_walk_kept_before_the_codestream_is_read_again_for_other_bytes() {
    use super::{Walks, parse_boxes, parse_boxes_kept};
    let bpcc = bx(b"bpcc", &[7; COMPONENTS as usize]);
    let with = |ihdr: Vec<u8>, colr_body: &[u8]| {
        file(&[
            jp2_ftyp(),
            jp2h(&[ihdr, bx(b"colr", colr_body), bpcc.clone()]),
            bx(b"xml ", b"<a/>"),
            jp2c(),
        ])
    };
    let srgb = with(good_ihdr(), &[1, 0, 0, 0, 0, 0, 16]);
    let gray = with(good_ihdr(), &[1, 0, 0, 0, 0, 0, 17]);
    // The `bpcc` holds a byte too many for an `ihdr` of one component fewer.
    let fault = with(ihdr(HEIGHT, WIDTH, COMPONENTS - 1), &[1, 0, 0, 0, 0, 0, 16]);
    let work = crate::WorkLimit::default();
    assert!(parse_boxes(&fault, &work).is_err());
    // What a parse read of the boxes before the codestream, or its fault.
    // Which boxes it keeps for the metadata depends on what the walks held.
    let read = |parsed: std::result::Result<super::Jp2File<'_>, super::BoxFault>| {
        format!(
            "{:?}",
            parsed.map(|file| (file.file_type, file.header, file.color))
        )
    };
    for (index, (first, then)) in [
        (&srgb, &gray),
        (&gray, &srgb),
        (&fault, &srgb),
        (&srgb, &fault),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(first.len(), then.len());
        let mut walks = Walks::default();
        if let Ok(parsed) = parse_boxes_kept(first, &work, &mut walks) {
            walks.give_back(parsed);
        }
        assert!(
            walks.walked.is_some(),
            "pair {index}: the first walk is kept"
        );
        assert_eq!(
            read(parse_boxes_kept(then, &work, &mut walks)),
            read(parse_boxes(then, &work)),
            "pair {index}"
        );
    }
}
