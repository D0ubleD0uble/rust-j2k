//! Unit tests for main-header parsing.
//!
//! Each header is assembled byte-for-byte from the Annex A field layout, so the
//! expected `MainHeader` is checked against the spec, not against our own
//! parser. On top of that,
//! [`siz_matches_opj_dump_across_the_conformance_corpus`] cross-checks the
//! parsed per-component geometry of all 23 conformance codestreams against the
//! `opj_dump` values recorded in the corpus manifest.

use super::markers::{Cod, Progression, Qcd, QuantStyle, Siz, SizComponent, Transform, marker};
use super::*;
use crate::Error;
use crate::synth;
use synth::seg;

thread_local! {
    /// The `SOT` marker segments [`visit_first_parts`] and [`first_part_at`]
    /// have read on this thread.
    pub(crate) static SOT_READS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// The first tile-part headers the fault walk has read again, for a
    /// later tile-part that restates a coding value, on this thread.
    pub(crate) static FIRST_REREADS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// The bytes of the main-header marker segments the walk has located
    /// on this thread.
    pub(crate) static MAIN_HEADER_BYTES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn be16(v: u16) -> [u8; 2] {
    v.to_be_bytes()
}

/// SIZ body (everything after `Lsiz`): 512x256 single tile, `csiz` components.
fn siz_body(csiz: u16, comps: &[(u8, u8, u8)]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&be16(0)); // Rsiz
    b.extend_from_slice(&512u32.to_be_bytes()); // Xsiz
    b.extend_from_slice(&256u32.to_be_bytes()); // Ysiz
    b.extend_from_slice(&0u32.to_be_bytes()); // XOsiz
    b.extend_from_slice(&0u32.to_be_bytes()); // YOsiz
    b.extend_from_slice(&512u32.to_be_bytes()); // XTsiz
    b.extend_from_slice(&256u32.to_be_bytes()); // YTsiz
    b.extend_from_slice(&0u32.to_be_bytes()); // XTOsiz
    b.extend_from_slice(&0u32.to_be_bytes()); // YTOsiz
    b.extend_from_slice(&be16(csiz));
    for &(ssiz, xr, yr) in comps {
        b.extend_from_slice(&[ssiz, xr, yr]);
    }
    b
}

/// One unsigned 16-bit component (Ssiz = depth-1 = 15, sign bit clear).
fn one_component() -> Vec<u8> {
    siz_body(1, &[(15, 1, 1)])
}

#[allow(clippy::too_many_arguments)]
fn cod_body(
    scod: u8,
    prog: u8,
    layers: u16,
    mct: u8,
    nl: u8,
    xcb: u8,
    ycb: u8,
    style: u8,
    transform: u8,
) -> Vec<u8> {
    let mut b = vec![scod, prog];
    b.extend_from_slice(&be16(layers));
    b.push(mct);
    b.extend_from_slice(&[nl, xcb, ycb, style, transform]);
    b
}

/// Default valid COD: LRCP, single layer, 5 levels, 64x64 code-blocks.
fn cod_default(transform: u8) -> Vec<u8> {
    cod_body(0, 0, 1, 0, 5, 4, 4, 0, transform)
}

/// QCD body, no quantization (reversible): one exponent byte per subband.
fn qcd_none(guard: u8, exponents: &[u8]) -> Vec<u8> {
    let mut b = vec![guard << 5]; // style 0 (no quantization) in the low 5 bits
    for &e in exponents {
        b.push(e << 3);
    }
    b
}

/// QCD body, scalar expounded: a 16-bit (exponent, mantissa) per subband.
fn qcd_expounded(guard: u8, steps: &[(u8, u16)]) -> Vec<u8> {
    let mut b = vec![(guard << 5) | 2];
    for &(e, m) in steps {
        b.extend_from_slice(&be16((u16::from(e) << 11) | (m & 0x07FF)));
    }
    b
}

/// Assemble SOC + segments + a terminating SOT marker.
fn codestream(segments: &[Vec<u8>]) -> Vec<u8> {
    let mut h = Vec::new();
    h.extend_from_slice(&be16(marker::SOC));
    for s in segments {
        h.extend_from_slice(s);
    }
    h.extend_from_slice(&be16(marker::SOT));
    h
}

#[test]
fn valid_reversible_header_parses() {
    let exps = [8u8; 16]; // 3*5 + 1 subbands for 5 levels
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_default(1)),
        seg(marker::QCD, &qcd_none(2, &exps)),
    ]);

    let (header, sot_offset, _) = parse_main_header(&bytes).expect("parse");

    assert_eq!(
        header,
        MainHeader::single_component(
            (512, 256),
            (16, false),
            (5, Transform::Reversible53),
            Qcd {
                style: QuantStyle::None,
                guard_bits: 2,
                steps: vec![(8, 0); 16],
            },
        )
    );
    // The offset points at the terminating SOT marker.
    assert_eq!(sot_offset, bytes.len() - 2);
    assert_eq!(&bytes[sot_offset..sot_offset + 2], &be16(marker::SOT));
}

#[test]
fn valid_irreversible_header_parses() {
    let steps = [(10u8, 1234u16); 16];
    let bytes = codestream(&[
        seg(marker::SIZ, &siz_body(1, &[(0x80 | 11, 1, 1)])), // signed 12-bit
        seg(marker::COD, &cod_default(0)),
        seg(marker::QCD, &qcd_expounded(1, &steps)),
    ]);

    let (header, _, _) = parse_main_header(&bytes).expect("parse");

    assert_eq!(header.siz.components[0].bit_depth, 12);
    assert!(header.siz.components[0].signed);
    assert_eq!(header.cod.coding.transform, Transform::Irreversible97);
    assert_eq!(header.qcd.style, QuantStyle::ScalarExpounded);
    assert_eq!(header.qcd.guard_bits, 1);
    assert_eq!(header.qcd.steps, vec![(10, 1234); 16]);
}

#[test]
fn derived_quant_keeps_single_step() {
    let mut body = vec![(2u8 << 5) | 1]; // guard 2, derived
    body.extend_from_slice(&be16((9 << 11) | 42)); // one (exp, mantissa)
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_default(0)),
        seg(marker::QCD, &body),
    ]);

    let (header, _, _) = parse_main_header(&bytes).expect("parse");
    assert_eq!(header.qcd.style, QuantStyle::ScalarDerived);
    assert_eq!(header.qcd.steps, vec![(9, 42)]);
}

#[test]
fn comment_segment_is_skipped() {
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COM, &[0, 1, b'h', b'i']),
        seg(marker::COD, &cod_default(1)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]);
    assert!(parse_main_header(&bytes).is_ok());
}

// --- reject matrix -------------------------------------------------------

fn err(bytes: &[u8]) -> Error {
    parse_main_header(bytes).expect_err("should reject")
}

#[test]
fn missing_soc_is_codestream() {
    // Starts with SIZ instead of SOC.
    let bytes = seg(marker::SIZ, &one_component());
    assert!(matches!(err(&bytes), Error::Codestream(_)));
}

#[test]
fn siz_not_first_is_codestream() {
    let bytes = codestream(&[seg(marker::COD, &cod_default(1))]);
    let e = err(&bytes);
    assert!(
        matches!(&e, Error::Codestream(m) if m.message().contains("first marker")),
        "{e:?}"
    );
}

/// A reserved code with no segment before `SIZ` is refused, as A.6 puts
/// `SIZ` first. OpenJPEG 2.5.0 skips it as an unknown marker.
#[test]
fn a_reserved_marker_before_siz_is_codestream() {
    let bytes = codestream(&[
        be16(0xFF30).to_vec(),
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_default(1)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]);
    let e = err(&bytes);
    assert!(
        matches!(&e, Error::Codestream(m) if m.message() == "`SIZ` must be the first marker after `SOC`"),
        "{e:?}"
    );
}

/// A SIZ whose length promises more than the input holds: the input ends
/// inside the main header, so more bytes may still complete it.
#[test]
fn truncated_main_header_segment_is_incomplete() {
    let mut bytes = be16(marker::SOC).to_vec();
    bytes.extend_from_slice(&be16(marker::SIZ));
    bytes.extend_from_slice(&be16(100));
    bytes.extend_from_slice(&[0, 0, 0, 0]);
    assert!(matches!(err(&bytes), Error::Incomplete(_)));
}

/// A segment body too short for its own fields is all there, so its length
/// is wrong, not cut short: the main-header walk read the whole of it.
#[test]
fn a_segment_too_short_for_its_fields_is_marker() {
    let mut body = one_component();
    body.truncate(body.len() - 1);
    let e = err(&codestream(&[seg(marker::SIZ, &body)]));
    assert!(matches!(e, Error::Marker(_)), "{e:?}");
}

/// A segment length below 2 cannot hold its own length field: `Marker`, in
/// the main header and in a tile-part header.
#[test]
fn a_segment_length_below_2_is_marker() {
    let mut bytes = codestream(&default_header());
    let at = bytes.len() - 2;
    bytes.splice(at..at, [0xFF, 0x64, 0x00, 0x01]);
    let e = err(&bytes);
    assert!(
        matches!(&e, Error::Marker(m) if m.message() == "marker segment length below 2"),
        "main header: {e:?}"
    );
    let bytes =
        assemble_with_tile_markers(&default_header(), &[vec![0xFF, 0x64, 0x00, 0x01]], &[0]);
    let e = perr(&bytes);
    assert!(
        matches!(&e, Error::Marker(m) if m.message() == "marker segment length below 2"),
        "tile-part header: {e:?}"
    );
}

/// A no-quantization `QCD` with no step entry, and a derived one with more
/// than one, have lengths that do not fit their style: `Marker`.
#[test]
fn a_step_table_of_the_wrong_length_is_marker() {
    for (qcd, what) in [
        (vec![2u8 << 5], "carries no step entries"),
        (
            vec![(2 << 5) | 1, 0x40, 0x00, 0x40, 0x00],
            "exactly one step entry",
        ),
    ] {
        let e = err(&codestream(&[
            seg(marker::SIZ, &one_component()),
            seg(marker::COD, &cod_default(1)),
            seg(marker::QCD, &qcd),
        ]));
        assert!(
            matches!(&e, Error::Marker(m) if m.message().contains(what)),
            "{what}: {e:?}"
        );
    }
}

#[test]
fn trailing_bytes_in_siz_is_marker() {
    let mut body = one_component();
    body.push(0xAB); // one byte the layout does not account for
    let bytes = codestream(&[
        seg(marker::SIZ, &body),
        seg(marker::COD, &cod_default(1)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]);
    assert!(matches!(err(&bytes), Error::Marker(_)));
}

#[test]
fn multiple_components_parse() {
    let bytes = codestream(&[
        seg(
            marker::SIZ,
            &siz_body(3, &[(15, 1, 1), (7, 2, 2), (7, 2, 2)]),
        ),
        seg(marker::COD, &cod_default(1)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]);
    let (header, _, _) = parse_main_header(&bytes).expect("multi-component header parses");
    assert_eq!(header.siz.components.len(), 3);
    // Each component keeps its own depth and sub-sampling.
    assert_eq!(header.siz.component_extent(0), Some((512, 256)));
    assert_eq!(header.siz.component_extent(1), Some((256, 128)));
    assert_eq!(header.siz.components[1].bit_depth, 8);
}

#[test]
fn zero_components_is_marker() {
    let bytes = codestream(&[seg(marker::SIZ, &siz_body(0, &[]))]);
    assert!(matches!(err(&bytes), Error::Marker(_)));
}

/// SIZ body with explicit geometry and one valid unsigned 15-bit component, so
/// the geometry-subset rejects (validated before the component list) can be
/// exercised one field at a time.
#[allow(clippy::too_many_arguments)]
fn siz_geom(x: u32, y: u32, xo: u32, yo: u32, xt: u32, yt: u32, xto: u32, yto: u32) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&be16(0)); // Rsiz
    for v in [x, y, xo, yo, xt, yt, xto, yto] {
        b.extend_from_slice(&v.to_be_bytes());
    }
    b.extend_from_slice(&be16(1)); // Csiz
    b.extend_from_slice(&[15, 1, 1]); // one unsigned 16-bit component
    b
}

#[test]
fn zero_size_image_is_marker() {
    let bytes = codestream(&[seg(marker::SIZ, &siz_geom(0, 256, 0, 0, 512, 256, 0, 0))]);
    assert!(matches!(err(&bytes), Error::Marker(_)));
}

#[test]
fn a_nonzero_image_and_tile_offset_is_accepted() {
    // A non-zero image origin with a tile origin at or before it (Table A-9) is
    // valid JPEG 2000 — the reference-grid geometry the conformance entries
    // p1_01 and p1_07 carry. `validate_geometry` must pass it.
    let mut siz = siz_of(1, &[(8, 1, 1)]);
    siz.x_size = 128;
    siz.y_size = 128;
    siz.x_offset = 5;
    siz.y_offset = 3;
    siz.tile_x_offset = 1;
    siz.tile_y_offset = 2;
    assert!(validate_geometry(&siz).is_ok());
}

#[test]
fn an_image_offset_at_or_past_the_far_edge_is_marker() {
    // Table A-9: `XOsiz < Xsiz`. An origin at the far edge encloses no image.
    let mut siz = siz_of(1, &[(8, 1, 1)]);
    siz.x_size = 64;
    siz.y_size = 64;
    siz.x_offset = 64;
    assert!(matches!(
        validate_geometry(&siz),
        Err(Error::Marker(d)) if d.message() == "image offset (64, 0) is not inside the reference grid 64x64"
    ));
}

#[test]
fn a_tile_offset_past_the_image_offset_is_marker() {
    // Table A-9: `XTOsiz <= XOsiz`. A tile grid starting right of the image
    // origin is malformed, not an undecoded feature.
    let mut siz = siz_of(1, &[(8, 1, 1)]);
    siz.x_size = 64;
    siz.y_size = 64;
    siz.x_offset = 2;
    siz.tile_x_offset = 3;
    assert!(matches!(validate_geometry(&siz), Err(Error::Marker(_))));
}

#[test]
fn a_first_tile_that_never_reaches_the_image_is_marker() {
    // Table A-9: `XTOsiz + XTsiz > XOsiz`. Otherwise the first tile column clips
    // to nothing and `tile_rect` hands `resolution_geoms` an empty leading tile.
    let mut siz = siz_of(1, &[(8, 1, 1)]);
    siz.x_size = 64;
    siz.y_size = 64;
    siz.x_offset = 10;
    siz.tile_x_offset = 0;
    siz.tile_width = 8; // 0 + 8 = 8 <= 10
    assert!(matches!(validate_geometry(&siz), Err(Error::Marker(_))));
}

#[test]
fn zero_size_tile_is_marker() {
    let bytes = codestream(&[seg(marker::SIZ, &siz_geom(512, 256, 0, 0, 0, 256, 0, 0))]);
    assert!(matches!(err(&bytes), Error::Marker(_)));
}

/// A tile grid finer than `Isot` can name has tiles no tile-part can reach, so
/// SIZ is malformed rather than merely unsupported. `Isot` runs 0..=65534
/// (Table A-10), which caps the grid at 65535 tiles.
#[test]
fn a_tile_grid_past_the_isot_range_is_marker() {
    // 65536 one-pixel tiles across a 65536x1 image: one tile past the limit.
    let bytes = codestream(&[seg(marker::SIZ, &siz_geom(65536, 1, 0, 0, 1, 1, 0, 0))]);
    assert!(matches!(err(&bytes), Error::Marker(_)));

    // 65535 tiles is the largest grid that fits, and it parses.
    let bytes = codestream(&[seg(marker::SIZ, &siz_geom(65535, 1, 0, 0, 1, 1, 0, 0))]);
    assert!(
        matches!(err(&bytes), Error::Codestream(_)),
        "reaches the missing-COD check"
    );
}

/// The tile grid SIZ describes, and each tile's rectangle on the reference grid.
/// The right and bottom tiles of a grid that does not divide the image evenly are
/// clipped, which is what makes an edge tile partial.
#[test]
fn the_tile_grid_covers_the_image_with_clipped_edge_tiles() {
    let header = parsed(&[
        // 40x40 image in 16x16 tiles: a 3x3 grid whose last row and column are
        // 8 wide, not 16.
        seg(marker::SIZ, &siz_geom(40, 40, 0, 0, 16, 16, 0, 0)),
        seg(marker::COD, &cod_default(1)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]);
    let siz = &header.siz;
    assert_eq!(siz.tile_grid(), (3, 3));
    assert_eq!(siz.num_tiles(), 9);

    let rect = |i| siz.tile_rect(i).expect("tile in the grid");
    assert_eq!(
        (rect(0).x0, rect(0).y0, rect(0).x1, rect(0).y1),
        (0, 0, 16, 16)
    );
    assert_eq!(
        (rect(1).x0, rect(1).x1),
        (16, 32),
        "tiles are numbered in raster order"
    );
    assert_eq!(
        (rect(2).x0, rect(2).x1),
        (32, 40),
        "the last column is clipped to the image"
    );
    assert_eq!(
        (rect(8).x0, rect(8).y0, rect(8).x1, rect(8).y1),
        (32, 32, 40, 40)
    );
    assert!(siz.tile_rect(9).is_none(), "past the grid");

    // Every tile of the grid, laid side by side, is the image and nothing else.
    let area: u64 = (0..siz.num_tiles()).map(|i| rect(i).area()).sum();
    assert_eq!(area, 40 * 40);
}

#[cfg(target_pointer_width = "64")]
#[test]
fn oversize_image_area_is_a_limit() {
    // 32769×16384 is just past the 2^29 default sample limit. The parse
    // itself leaves the area to the limit, which knows the caller's options.
    let n = 16384;
    let siz = siz_of_geom(2 * n + 1, n);
    let cap = crate::samples::cap(&crate::SampleLimit::Default, 0);
    let e = crate::samples::check_codestream(&siz, 0, cap).unwrap_err();
    assert!(
        matches!(&e, Error::Limit(m) if m.message().starts_with("image area 32769x16384 needs")),
        "got {e:?}"
    );
    // 32768×16384 is exactly the limit, and fits.
    assert!(crate::samples::check_codestream(&siz_of_geom(2 * n, n), 0, cap).is_ok());
    // One level down the area is a quarter, and fits.
    assert!(crate::samples::check_codestream(&siz, 1, cap).is_ok());
}

/// The SIZ of a `width` x `height` single-component image, one tile.
#[cfg(target_pointer_width = "64")]
fn siz_of_geom(width: u32, height: u32) -> Siz {
    decode_siz(Cursor::new(&siz_geom(
        width, height, 0, 0, width, height, 0, 0,
    )))
    .unwrap()
}

#[test]
fn tile_larger_than_image_is_accepted() {
    // A tile larger than the image (XTsiz > Xsiz) is legal — the tile clips to
    // the image and the grid is still single-tile — so it must parse, pinning
    // the `<` boundary in the multi-tile check against a future `!=` tightening.
    let exps = [8u8; 16];
    let bytes = codestream(&[
        seg(marker::SIZ, &siz_geom(512, 256, 0, 0, 1024, 512, 0, 0)),
        seg(marker::COD, &cod_default(1)),
        seg(marker::QCD, &qcd_none(2, &exps)),
    ]);
    assert!(parse_main_header(&bytes).is_ok());
}

#[test]
fn every_progression_order_parses() {
    for (code, want) in [
        (0, Progression::Lrcp),
        (1, Progression::Rlcp),
        (2, Progression::Rpcl),
        (3, Progression::Pcrl),
        (4, Progression::Cprl),
    ] {
        let bytes = codestream(&[
            seg(marker::SIZ, &one_component()),
            seg(marker::COD, &cod_body(0, code, 1, 0, 5, 4, 4, 0, 1)),
            seg(marker::QCD, &qcd_none(2, &[8; 16])),
        ]);
        let (header, _, _) = parse_main_header(&bytes).unwrap_or_else(|e| panic!("{code}: {e:?}"));
        assert_eq!(header.cod.progression, want, "progression code {code}");
    }
}

#[test]
fn reserved_progression_order_is_marker() {
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_body(0, 5, 1, 0, 5, 4, 4, 0, 1)),
    ]);
    assert!(matches!(err(&bytes), Error::Marker(_)));
}

#[test]
fn reserved_progression_is_marker() {
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_body(0, 7, 1, 0, 5, 4, 4, 0, 1)),
    ]);
    assert!(matches!(err(&bytes), Error::Marker(_)));
}

#[test]
fn multiple_layers_parse() {
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_body(0, 0, 5, 0, 5, 4, 4, 0, 1)), // 5 layers
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]);
    let (header, _, _) = parse_main_header(&bytes).expect("multi-layer header parses");
    assert_eq!(header.cod.layers, 5);
}

#[test]
fn zero_layers_is_marker() {
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_body(0, 0, 0, 0, 5, 4, 4, 0, 1)),
    ]);
    assert!(matches!(err(&bytes), Error::Marker(_)));
}

/// A main header whose COD signals an explicit precinct partition (`Scod` bit 0)
/// with `sizes` as its `SPcod` tail, wrapped in a complete codestream. Two
/// decomposition levels, so a partition is three bytes.
fn with_precincts(sizes: &[u8]) -> Vec<u8> {
    let mut cod = cod_body(0x01, 0, 1, 0, 2, 4, 4, 0, 1);
    cod.extend_from_slice(sizes);
    let header = vec![
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod),
        seg(marker::QCD, &qcd_none(2, &[8; 7])),
    ];
    let data = [0xDE, 0xAD];
    assemble(&header, &synth::sot(0, psot_for(&data), 0, 1), &data, true)
}

/// `Scod` bit 0 adds one `SPcod` byte per resolution — `NL + 1` of them, coarsest
/// first — each packing `PPx` in the low nibble and `PPy` in the high one
/// (Table A-21).
#[test]
fn explicit_precinct_sizes_parse_from_spcod() {
    // Three resolutions: 2^0 × 2^1, 2^6 × 2^5, 2^7 × 2^7.
    let bytes = with_precincts(&[0x10, 0x56, 0x77]);
    let cs = parse(&bytes).expect("explicit precincts parse");
    assert_eq!(
        cs.header.cod.coding.precinct_sizes,
        vec![(0, 1), (6, 5), (7, 7)],
        "PPx is the low nibble, PPy the high one"
    );
    let coding = &cs.header.components[0].coding;
    assert_eq!(coding.precinct(0), (0, 1));
    assert_eq!(coding.precinct(2), (7, 7));
}

/// A maximal partition — `Scod` bit 0 clear — carries no `SPcod` bytes and reads
/// back as `(15, 15)` everywhere, the single precinct that spans any
/// tile-component under 2^15 on a side.
#[test]
fn an_implicit_precinct_partition_is_maximal() {
    let data = [0xDE, 0xAD];
    let bytes = assemble(
        &default_header(),
        &synth::sot(0, psot_for(&data), 0, 1),
        &data,
        true,
    );
    let cs = parse(&bytes).expect("implicit precincts parse");
    assert!(cs.header.cod.coding.precinct_sizes.is_empty());
    assert_eq!(cs.header.components[0].coding.precinct(0), (15, 15));
    assert_eq!(cs.header.components[0].coding.precinct(5), (15, 15));
}

/// A 2^0 precinct is legal only at the coarsest resolution (Table A-21): above
/// it the precinct halves onto the subband grid, so a zero exponent would ask
/// for a partition that does not exist. That is an illegal field encoding, not a
/// missing feature.
#[test]
fn a_zero_precinct_exponent_above_resolution_zero_is_a_marker_error() {
    assert!(
        parse(&with_precincts(&[0x00, 0x55, 0x55])).is_ok(),
        "2^0 is legal at resolution 0"
    );
    for sizes in [[0x55, 0x50, 0x55], [0x55, 0x05, 0x55]] {
        assert!(
            matches!(perr(&with_precincts(&sizes)), Error::Marker(_)),
            "{sizes:02X?}"
        );
    }
}

#[test]
fn sop_and_eph_flags_parse_independently() {
    for (scod, sop, eph) in [
        (0x00, false, false),
        (0x02, true, false), // p0_12 signals SOP only
        (0x04, false, true), // p0_11 signals EPH only
        (0x06, true, true),
    ] {
        let bytes = codestream(&[
            seg(marker::SIZ, &one_component()),
            seg(marker::COD, &cod_body(scod, 0, 1, 0, 5, 4, 4, 0, 1)),
            seg(marker::QCD, &qcd_none(2, &[8; 16])),
        ]);
        let (header, _, _) =
            parse_main_header(&bytes).unwrap_or_else(|e| panic!("{scod:#04X}: {e:?}"));
        assert_eq!(
            (header.cod.use_sop, header.cod.use_eph),
            (sop, eph),
            "Scod {scod:#04X}"
        );
    }
}

/// `Scod` bits 3-7 are reserved; setting one is an illegal field, not a feature
/// we have yet to decode.
#[test]
fn reserved_scod_bits_are_marker() {
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_body(0x08, 0, 1, 0, 5, 4, 4, 0, 1)),
    ]);
    assert!(matches!(err(&bytes), Error::Marker(_)));
}

#[test]
fn reversible_color_transform_parses() {
    // Three matching components, 5/3 wavelet, MCT signaled: this is RCT.
    let bytes = codestream(&[
        seg(marker::SIZ, &siz_body(3, &[(7, 1, 1); 3])),
        seg(marker::COD, &cod_body(0, 0, 1, 1, 5, 4, 4, 0, 1)), // mct = 1, 5/3
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]);
    let (header, _, _) = parse_main_header(&bytes).expect("RCT header parses");
    assert!(header.cod.multiple_component_transform);
    assert_eq!(header.cod.coding.transform, Transform::Reversible53);
}

/// The wavelet chooses the transform, so MCT on the 9/7 path is ICT (issue #76).
/// A well-formed three-component 9/7 codestream with the transform signaled
/// parses; the geometry check accepts three matching components on either arm.
#[test]
fn irreversible_color_transform_parses() {
    let header = parsed(&[
        seg(marker::SIZ, &siz_body(3, &[(7, 1, 1); 3])),
        seg(marker::COD, &cod_body(0, 0, 1, 1, 5, 4, 4, 0, 0)), // mct = 1, 9/7
        seg(marker::QCD, &qcd_expounded(2, &[(8, 0); 16])),
    ]);
    assert!(header.cod.multiple_component_transform);
    assert_eq!(header.cod.coding.transform, Transform::Irreversible97);
}

/// The three color components must share a wavelet: a COC that moves one of the
/// first three to the other arm makes the transform undefined (integers on one,
/// floats on another), and is rejected. G.2 allows RCT only with the 5/3 and
/// G.3 ICT only with the 9/7, so the pairing is an illegal field, not a
/// missing feature.
#[test]
fn a_color_transform_over_mixed_wavelets_is_marker() {
    // All-9/7 COD with MCT; a COC drops component 1 to 5/3.
    let bytes = codestream(&[
        seg(marker::SIZ, &siz_body(3, &[(7, 1, 1); 3])),
        seg(marker::COD, &cod_body(0, 0, 1, 1, 5, 4, 4, 0, 0)), // mct = 1, 9/7
        seg(marker::COC, &coc_body(&[1], 0, 5, 4, 4, 0, 1)),    // component 1 → 5/3
        seg(marker::QCD, &qcd_expounded(2, &[(8, 0); 16])),
    ]);
    let e = err(&bytes);
    assert!(
        matches!(&e, Error::Marker(m) if m.message().contains("different wavelet")),
        "got {e:?}"
    );
}

/// `Smct = 2` selects Part 2's array MCT, a different feature.
#[test]
fn array_multiple_component_transform_is_unsupported() {
    let bytes = codestream(&[
        seg(marker::SIZ, &siz_body(3, &[(7, 1, 1); 3])),
        seg(marker::COD, &cod_body(0, 0, 1, 2, 5, 4, 4, 0, 1)), // mct = 2
    ]);
    assert!(matches!(err(&bytes), Error::Unsupported(_)));
}

/// The color transform is defined over the first three components, so on an
/// image of one or two it has nothing to apply to. OpenJPEG skips it there
/// (`opj_tcd_mct_decode`), and so does this decoder: the header parses, with
/// the flag kept as read, and either wavelet passes.
#[test]
fn a_color_transform_on_fewer_than_three_components_is_skipped() {
    for count in [1u16, 2] {
        for wavelet in [0, 1] {
            let header = parsed(&[
                seg(
                    marker::SIZ,
                    &siz_body(count, &vec![(7, 1, 1); count.into()]),
                ),
                seg(marker::COD, &cod_body(0, 0, 1, 1, 5, 4, 4, 0, wavelet)),
                seg(marker::QCD, &qcd_expounded(2, &[(8, 0); 16])),
            ]);
            assert!(header.cod.multiple_component_transform);
            assert!(!crate::mct::applies(true, header.components.len()));
        }
    }
}

/// The same on a tile: a tile-part COD that signals the transform on a
/// one-component image passes the tile check, which looks at no component
/// past the first.
#[test]
fn a_tile_color_transform_on_one_component_is_skipped() {
    let tile_cod = seg(marker::COD, &cod_body(0, 0, 1, 1, 5, 4, 4, 0, 1));
    let data = [0u8];
    let psot = psot_for(&data) + tile_cod.len() as u32;
    let mut bytes = be16(marker::SOC).to_vec();
    for part in default_header() {
        bytes.extend_from_slice(&part);
    }
    bytes.extend_from_slice(&synth::sot(0, psot, 0, 1));
    bytes.extend_from_slice(&tile_cod);
    bytes.extend_from_slice(&be16(marker::SOD));
    bytes.extend_from_slice(&data);
    bytes.extend_from_slice(&be16(marker::EOC));
    parse(&bytes).expect("a tile COD with the transform on one component");
}

/// The three transformed components must share a depth, sign, and sub-sampling.
#[test]
fn color_transform_needs_matching_components() {
    let bytes = codestream(&[
        seg(
            marker::SIZ,
            &siz_body(3, &[(7, 1, 1), (11, 1, 1), (7, 1, 1)]),
        ),
        seg(marker::COD, &cod_body(0, 0, 1, 1, 5, 4, 4, 0, 1)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]);
    assert!(matches!(err(&bytes), Error::Marker(_)));
}

#[test]
fn reserved_transform_is_marker() {
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_body(0, 0, 1, 0, 5, 4, 4, 0, 5)),
    ]);
    assert!(matches!(err(&bytes), Error::Marker(_)));
}

#[test]
fn out_of_subset_marker_is_unsupported() {
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_default(1)),
        seg(marker::MCT, &[0, 0]), // a Part 2 multiple-component transform
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]);
    assert!(matches!(err(&bytes), Error::Unsupported(_)));
}

/// A POC marker is decoded now: it parses into progression volumes rather than
/// being rejected. A single volume covering the whole codestream in LRCP is a
/// no-op relative to the COD order, but it must round-trip through the parser.
#[test]
fn a_poc_marker_parses_into_volumes() {
    // One volume: resolutions [0, 6), components [0, 1), layers [0, 1), LRCP.
    let poc = [0u8, 0, 0, 1, 6, 1, 0];
    let header = vec![
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_default(1)),
        seg(marker::POC, &poc),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ];
    let data = [0xDE, 0xAD];
    let bytes = assemble(&header, &synth::sot(0, psot_for(&data), 0, 1), &data, true);
    let cs = parse(&bytes).expect("POC parses");
    assert_eq!(cs.header.poc.len(), 1);
    let v = cs.header.poc[0];
    assert_eq!((v.res_start, v.res_end), (0, 6));
    assert_eq!((v.comp_start, v.comp_end), (0, 1));
    assert_eq!(v.layer_end, 1);
    assert_eq!(v.progression, markers::Progression::Lrcp);
}

/// A POC body of `n` copies of the whole-codestream LRCP volume.
fn poc_volumes(n: usize) -> Vec<u8> {
    [0u8, 0, 0, 1, 6, 1, 0]
        .iter()
        .copied()
        .cycle()
        .take(7 * n)
        .collect()
}

/// `LYEpoc` ranges over 1–65535 (Table A-33): a zero-layer volume would enclose
/// no packets, so it is a malformed field like an empty resolution or component
/// range, not a no-op.
#[test]
fn a_poc_volume_with_zero_layers_is_a_marker_error() {
    let poc = [0u8, 0, 0, 0, 6, 1, 0]; // LYEpoc == 0
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_default(1)),
        seg(marker::POC, &poc),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]);
    assert!(matches!(err(&bytes), Error::Marker(_)));
}

/// The volume list is capped at OpenJPEG's 32 (`opj_tcp_t::pocs`): every volume
/// re-enumerates the packet space and a duplicate emission consumes no bitstream
/// bytes, so an uncapped list buys quadratic work with linear input. 32 volumes
/// parse; 33 reject as the guard, whether they arrive in one marker or split
/// across two.
#[test]
fn a_poc_past_the_volume_guard_is_a_limit() {
    let header = |poc_segs: &[Vec<u8>]| {
        let mut h = vec![
            seg(marker::SIZ, &one_component()),
            seg(marker::COD, &cod_default(1)),
        ];
        h.extend(poc_segs.iter().cloned());
        h.push(seg(marker::QCD, &qcd_none(2, &[8; 16])));
        h
    };
    let at_cap = codestream(&header(&[seg(marker::POC, &poc_volumes(32))]));
    assert!(
        parse_main_header(&at_cap).is_ok(),
        "32 volumes are within the guard"
    );

    let one_marker = codestream(&header(&[seg(marker::POC, &poc_volumes(33))]));
    assert!(crate::error::is_fixed_limit(
        &err(&one_marker),
        crate::LimitKind::PocVolumes
    ));

    let split = codestream(&header(&[
        seg(marker::POC, &poc_volumes(20)),
        seg(marker::POC, &poc_volumes(13)),
    ]));
    assert!(crate::error::is_fixed_limit(
        &err(&split),
        crate::LimitKind::PocVolumes
    ));
}

/// The guard bounds the list a tile walks. A tile POC replaces the main
/// header's, so a main header at the cap leaves a tile-part POC room, and the
/// main volumes do not count against it. The tile's own volumes still share
/// the guard across its markers: 20 and 13 reject.
#[test]
fn the_poc_guard_binds_the_volumes_a_tile_walks() {
    let header = vec![
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_default(1)),
        seg(marker::POC, &poc_volumes(32)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ];
    let tile_poc = seg(marker::POC, &poc_volumes(1));
    let bytes = assemble_with_tile_markers(&header, &[tile_poc], &[1, 2]);
    let cs = parse(&bytes).expect("a tile POC replaces the 32 main volumes");
    assert_eq!(cs.tile_header(0).expect("resolve tile 0").poc.len(), 1);

    let split = [
        seg(marker::POC, &poc_volumes(20)),
        seg(marker::POC, &poc_volumes(13)),
    ];
    let bytes = assemble_with_tile_markers(&header, &split, &[1, 2]);
    let error = parse(&bytes).expect_err("33 tile volumes should reject");
    assert!(crate::error::is_fixed_limit(
        &error,
        crate::LimitKind::PocVolumes
    ));
}

/// `Xcrg`/`Ycrg` big-endian per component — the `CRG` body (A.9.1).
fn crg_body(offsets: &[(u16, u16)]) -> Vec<u8> {
    let mut b = Vec::with_capacity(offsets.len() * 4);
    for &(x, y) in offsets {
        b.extend_from_slice(&be16(x));
        b.extend_from_slice(&be16(y));
    }
    b
}

/// A CRG records one `(Xcrg, Ycrg)` sub-pixel offset per component; the decode is
/// unaffected (the offsets are for display registration, A.9.1). The values match
/// the ones `p0_03` carries.
#[test]
fn a_crg_marker_records_the_registration_offsets() {
    let header = vec![
        seg(marker::SIZ, &siz_body(3, &[(15, 1, 1); 3])),
        seg(marker::COD, &cod_default(1)),
        seg(
            marker::CRG,
            &crg_body(&[(65424, 32558), (0, 0), (1, 0xFFFF)]),
        ),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ];
    let data = [0xDE, 0xAD];
    let bytes = assemble(&header, &synth::sot(0, psot_for(&data), 0, 1), &data, true);
    let cs = parse(&bytes).expect("CRG parses");
    assert_eq!(cs.header.crg, vec![(65424, 32558), (0, 0), (1, 0xFFFF)]);
}

/// The CRG body is exactly `4 · Csiz` bytes; a body of any other length is a
/// malformed field, not a missing feature — like OpenJPEG's own length check.
#[test]
fn a_crg_of_the_wrong_length_is_a_marker_error() {
    // Two components need 8 bytes; give 4.
    let bytes = codestream(&[
        seg(marker::SIZ, &siz_body(2, &[(15, 1, 1); 2])),
        seg(marker::COD, &cod_default(1)),
        seg(marker::CRG, &crg_body(&[(1, 2)])),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]);
    assert!(matches!(err(&bytes), Error::Marker(_)));
}

/// One CRG per codestream (A.9.1); a second is a malformed header.
#[test]
fn a_duplicate_crg_is_a_codestream_error() {
    let crg = seg(marker::CRG, &crg_body(&[(1, 2)]));
    let mut segs = vec![
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_default(1)),
    ];
    segs.push(crg.clone());
    segs.push(crg);
    segs.push(seg(marker::QCD, &qcd_none(2, &[8; 16])));
    assert!(matches!(err(&codestream(&segs)), Error::Codestream(_)));
}

#[test]
fn missing_cod_is_codestream() {
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]);
    assert!(matches!(err(&bytes), Error::Codestream(_)));
}

#[test]
fn missing_qcd_is_codestream() {
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_default(1)),
    ]);
    assert!(matches!(err(&bytes), Error::Codestream(_)));
}

#[test]
fn duplicate_cod_is_codestream() {
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_default(1)),
        seg(marker::COD, &cod_default(1)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]);
    assert!(matches!(err(&bytes), Error::Codestream(_)));
}

#[test]
fn reserved_decomposition_levels_is_marker() {
    // Table A-15 allows 0–32 levels; 33 is a reserved encoding, rejected at
    // parse rather than deep in tier-2.
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_body(0, 0, 1, 0, 33, 4, 4, 0, 1)),
        seg(marker::QCD, &qcd_none(2, &[8; 97])),
    ]);
    assert!(matches!(err(&bytes), Error::Marker(_)));
}

#[test]
fn too_few_qcd_steps_for_the_decomposition_is_marker() {
    // NL = 5 needs 3·5 + 1 = 16 entries; 10 leaves subbands without a step.
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_default(1)),
        seg(marker::QCD, &qcd_none(2, &[8; 10])),
    ]);
    assert!(matches!(err(&bytes), Error::Marker(_)));
}

#[test]
fn too_few_expounded_qcd_steps_is_marker() {
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_default(0)),
        seg(marker::QCD, &qcd_expounded(1, &[(10, 1234); 3])),
    ]);
    assert!(matches!(err(&bytes), Error::Marker(_)));
}

#[test]
fn irreversible_wavelet_with_no_quantization_is_marker() {
    // 9/7 coefficients need a scalar step to mean anything; the pairing is
    // rejected at parse rather than misreported during dequantization.
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_default(0)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]);
    assert!(matches!(err(&bytes), Error::Marker(_)));
}

#[test]
fn reserved_quant_style_is_marker() {
    let mut body = vec![(2u8 << 5) | 3]; // style 3 is reserved
    body.extend_from_slice(&be16(0));
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_default(0)),
        seg(marker::QCD, &body),
    ]);
    assert!(matches!(err(&bytes), Error::Marker(_)));
}

#[test]
fn oversized_qcd_step_table_is_capped() {
    // 120 one-byte entries, more than the 3·32 + 1 subbands a 32-level
    // decomposition can carry. The excess is dropped — OpenJPEG caps at
    // J2K_MAXBANDS and decodes — so a 65535-byte Lqcd cannot be cloned into
    // every component's parameters (the memory amplifier).
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_default(1)),
        seg(marker::QCD, &qcd_none(2, &[8; 120])),
    ]);
    let (header, _, _) = parse_main_header(&bytes).expect("padding parses");
    assert_eq!(header.qcd.steps.len(), 97);
    assert_eq!(header.qcd.steps[0], (8, 0));
}

#[test]
fn oversized_expounded_qcd_step_table_is_capped() {
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_default(0)),
        seg(marker::QCD, &qcd_expounded(1, &[(10, 1234); 120])),
    ]);
    let (header, _, _) = parse_main_header(&bytes).expect("padding parses");
    assert_eq!(header.qcd.steps.len(), 97);
    assert_eq!(header.qcd.steps[0], (10, 1234));
}

#[test]
fn full_depth_qcd_step_table_parses() {
    // Exactly 97 entries is legal even though this COD only needs 16.
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_default(1)),
        seg(marker::QCD, &qcd_none(2, &[8; 97])),
    ]);
    assert!(parse_main_header(&bytes).is_ok());
}

#[test]
fn eoc_before_tile_part_is_codestream() {
    let mut bytes = be16(marker::SOC).to_vec();
    bytes.extend_from_slice(&seg(marker::SIZ, &one_component()));
    bytes.extend_from_slice(&seg(marker::COD, &cod_default(1)));
    bytes.extend_from_slice(&seg(marker::QCD, &qcd_none(2, &[8; 16])));
    bytes.extend_from_slice(&be16(marker::EOC));
    assert!(matches!(err(&bytes), Error::Codestream(_)));
}

#[test]
fn non_marker_ff00_and_ffff_are_lost_sync() {
    // 0xFF00 and 0xFFFF are assigned to no marker; walking them as segments
    // would read the following bytes as a length. They are lost sync, a
    // malformed codestream rather than an unsupported feature.
    for code in [0xFF00u16, 0xFFFF] {
        let mut bytes = be16(marker::SOC).to_vec();
        bytes.extend_from_slice(&seg(marker::SIZ, &one_component()));
        bytes.extend_from_slice(&be16(code));
        bytes.extend_from_slice(&[0x00, 0x04, 0xAA, 0xBB]); // a plausible fake segment
        assert!(matches!(err(&bytes), Error::Codestream(_)), "{code:#06X}");
    }
}

#[test]
fn unknown_marker_without_a_length_is_incomplete() {
    // Stepping over an unknown marker needs its length to be there. At the very
    // end of the input there is nothing to read: the input ends inside the main
    // header, which more bytes may complete.
    let mut bytes = be16(marker::SOC).to_vec();
    bytes.extend_from_slice(&seg(marker::SIZ, &one_component()));
    bytes.extend_from_slice(&be16(0xFF01)); // not a marker we know
    assert!(matches!(err(&bytes), Error::Incomplete(_)));
}

// --- tile-part walk (issue #6) -------------------------------------------
//
// As with the main header, each stream is assembled from the Annex A field
// layout so the expectation is checked against the spec, not the parser. The
// `opj_dump` cross-check on real seed codestreams lands with the fixture
// corpus (#4); these synthetic cases pin the offset/length and reject logic.

/// A complete, in-subset main header: SIZ + reversible COD + no-quant QCD.
fn default_header() -> Vec<Vec<u8>> {
    vec![
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_default(1)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]
}

/// SOC + `header` + `sot` + SOD + `data`, optionally closed by EOC.
fn assemble(header: &[Vec<u8>], sot: &[u8], data: &[u8], eoc: bool) -> Vec<u8> {
    let mut s = be16(marker::SOC).to_vec();
    for part in header {
        s.extend_from_slice(part);
    }
    s.extend_from_slice(sot);
    s.extend_from_slice(&be16(marker::SOD));
    s.extend_from_slice(data);
    if eoc {
        s.extend_from_slice(&be16(marker::EOC));
    }
    s
}

/// `Psot` spanning one tile-part: the 12-byte SOT segment, the 2-byte SOD
/// marker, plus the packet data.
fn psot_for(data: &[u8]) -> u32 {
    (12 + 2 + data.len()) as u32
}

fn perr(bytes: &[u8]) -> Error {
    parse(bytes).expect_err("should reject")
}

#[test]
fn valid_single_tile_part_parses() {
    let data = [0xDE, 0xAD, 0xBE, 0xEF];
    let sot = synth::sot(0, psot_for(&data), 0, 1);
    let bytes = assemble(&default_header(), &sot, &data, true);

    let cs = parse(&bytes).expect("parse");
    assert_eq!(cs.tiles.len(), 1);
    assert_eq!(cs.tiles[0].index, 0);
    assert_eq!(cs.tiles[0].data.as_ref(), &data[..]);
    assert_eq!(cs.header.cod.coding.transform, Transform::Reversible53);
}

#[test]
fn psot_zero_runs_to_eoc() {
    let data = [1, 2, 3, 4, 5];
    let sot = synth::sot(0, 0, 0, 1); // last tile-part: extends to EOC
    let bytes = assemble(&default_header(), &sot, &data, true);

    let cs = parse(&bytes).expect("parse");
    assert_eq!(cs.tiles[0].data.as_ref(), &data[..]);
}

/// Bytes after the closing EOC are ignored when `Psot` declares the length,
/// as OpenJPEG ignores them. A `Psot = 0` tile-part has no declared length —
/// everything to the buffer-end EOC is the tile (also OpenJPEG's reading, and
/// the only sound one: SOP's raw `Nsop` bytes can spell `FF D9`, so scanning
/// for an earlier EOC could truncate a valid tile).
#[test]
fn trailing_bytes_after_eoc_are_ignored_when_psot_declares_the_length() {
    let data = [1, 2, 3, 4, 5];
    let sot = synth::sot(0, psot_for(&data), 0, 1);
    let mut bytes = assemble(&default_header(), &sot, &data, true);
    bytes.extend_from_slice(&[0xAB, 0xCD, 0xFF, 0xD9]); // garbage ending in FF D9
    let cs = parse(&bytes).expect("trailing bytes after the declared extent");
    assert_eq!(cs.tiles[0].data.as_ref(), &data[..]);

    // With Psot = 0 the same tail is absorbed into the tile up to the final
    // EOC; the packet self-check downstream is what rejects it. Anchoring is
    // pinned here: the embedded FF D9 must NOT terminate the data early.
    let sot = synth::sot(0, 0, 0, 1);
    let mut bytes = assemble(&default_header(), &sot, &data, true);
    bytes.extend_from_slice(&[0xAB, 0xCD, 0xFF, 0xD9]);
    let cs = parse(&bytes).expect("EOC anchored at the buffer end");
    assert_eq!(cs.tiles[0].data.len(), data.len() + 4);
}

#[test]
fn empty_tile_part_data_parses() {
    let sot = synth::sot(0, psot_for(&[]), 0, 1);
    let bytes = assemble(&default_header(), &sot, &[], true);

    let cs = parse(&bytes).expect("parse");
    assert!(cs.tiles[0].data.is_empty());
}

#[test]
fn tile_part_header_comment_is_skipped() {
    let data = [9, 9];
    let com = seg(marker::COM, &[0, 1, b'x']);
    let psot = (12 + com.len() + 2 + data.len()) as u32;

    let mut bytes = be16(marker::SOC).to_vec();
    for part in default_header() {
        bytes.extend_from_slice(&part);
    }
    bytes.extend_from_slice(&synth::sot(0, psot, 0, 1));
    bytes.extend_from_slice(&com);
    bytes.extend_from_slice(&be16(marker::SOD));
    bytes.extend_from_slice(&data);
    bytes.extend_from_slice(&be16(marker::EOC));

    let cs = parse(&bytes).expect("parse");
    assert_eq!(cs.tiles[0].data.as_ref(), &data[..]);
}

/// `Isot` must name a tile the grid holds. The default header is a single tile,
/// so tile 1 does not exist and the codestream is malformed.
#[test]
fn a_tile_index_past_the_grid_is_codestream() {
    let sot = synth::sot(1, 0, 0, 1); // Isot = 1, but the grid holds one tile
    let bytes = assemble(&default_header(), &sot, &[1, 2], true);
    assert!(matches!(perr(&bytes), Error::Codestream(_)));
}

/// `TNsot` states how many tile-parts the tile has. A tile that declares two and
/// carries one is truncated, whatever the rest of the codestream says.
#[test]
fn a_tnsot_the_tile_parts_do_not_add_up_to_is_codestream() {
    let data = [1, 2];
    let sot = synth::sot(0, psot_for(&data), 0, 2); // TNsot = 2, but only one part follows
    let bytes = assemble(&default_header(), &sot, &data, true);
    assert!(matches!(perr(&bytes), Error::Codestream(_)));
}

/// A tile's parts are numbered from zero and arrive in order (A.4.2), so the
/// first one to appear must be `TPsot = 0`. Starting at 1 means part 0 is missing.
#[test]
fn a_tile_part_index_out_of_order_is_codestream() {
    let sot = synth::sot(0, 0, 1, 1); // TPsot = 1 with no part 0 before it
    let bytes = assemble(&default_header(), &sot, &[1, 2], true);
    assert!(matches!(perr(&bytes), Error::Codestream(_)));
}

/// A tile split across several tile-parts is one tile: its parts' packet bytes
/// are joined, in `TPsot` order, into the single stream the packet walk reads.
/// A tile-part holds a whole number of packets (B.9), so the join is exact.
#[test]
fn several_tile_parts_of_one_tile_are_joined_in_order() {
    let first_data = [7, 7, 7];
    // TNsot = 0 in the first part: "not stated yet", which A.4.2 allows.
    let first = synth::sot(0, psot_for(&first_data), 0, 0);

    let mut bytes = be16(marker::SOC).to_vec();
    for part in default_header() {
        bytes.extend_from_slice(&part);
    }
    bytes.extend_from_slice(&first);
    bytes.extend_from_slice(&be16(marker::SOD));
    bytes.extend_from_slice(&first_data);
    // The last part carries Psot = 0, so it runs to the closing EOC.
    bytes.extend_from_slice(&synth::sot(0, 0, 1, 2));
    bytes.extend_from_slice(&be16(marker::SOD));
    bytes.extend_from_slice(&[8, 8]);
    bytes.extend_from_slice(&be16(marker::EOC));

    let cs = parse(&bytes).expect("two tile-parts of one tile");
    assert_eq!(cs.tiles.len(), 1);
    assert_eq!(cs.tiles[0].data.as_ref(), &[7, 7, 7, 8, 8]);
}

/// Every tile of the grid must be carried. A codestream that names a 2x1 grid and
/// ships one tile describes an image it does not contain — a truncation, not a
/// feature to decode around.
#[test]
fn a_tile_with_no_tile_part_is_codestream() {
    let header = vec![
        // 512x256 in 256-wide tiles: a 2x1 grid.
        seg(marker::SIZ, &siz_geom(512, 256, 0, 0, 256, 256, 0, 0)),
        seg(marker::COD, &cod_default(1)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ];
    // Only tile 0 is carried; tile 1 never appears.
    let bytes = assemble(&header, &synth::sot(0, 0, 0, 1), &[1, 2], true);
    assert!(matches!(perr(&bytes), Error::Codestream(_)));
}

// --- encoder quirks OpenJPEG corrects (issue #282) ----------------------

/// One tile-part for [`tile_parts`]: `(Isot, TPsot, TNsot, header markers)`.
type Part = (u16, u8, u8, Vec<Vec<u8>>);

/// SOC, `header`, then each part with one data byte of its own, then EOC.
fn tile_parts(header: &[Vec<u8>], parts: &[Part]) -> Vec<u8> {
    let mut bytes = be16(marker::SOC).to_vec();
    for s in header {
        bytes.extend_from_slice(s);
    }
    for (at, (isot, tpsot, tnsot, markers)) in parts.iter().enumerate() {
        let markers = markers.concat();
        let data = [at as u8];
        let psot = psot_for(&data) + markers.len() as u32;
        bytes.extend_from_slice(&synth::sot(*isot, psot, *tpsot, *tnsot));
        bytes.extend_from_slice(&markers);
        bytes.extend_from_slice(&be16(marker::SOD));
        bytes.extend_from_slice(&data);
    }
    bytes.extend_from_slice(&be16(marker::EOC));
    bytes
}

/// A 2x1 grid of one component.
fn two_tiles() -> Vec<Vec<u8>> {
    vec![
        seg(marker::SIZ, &siz_geom(512, 256, 0, 0, 256, 256, 0, 0)),
        seg(marker::COD, &cod_default(1)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]
}

/// Parts numbered 0 to N with N declared, interleaved across two tiles, as
/// Adobe Photoshop's plug-in writes them. OpenJPEG raises every count by one
/// (`opj_j2k_need_nb_tile_parts_correction`), and so does this decoder: each
/// tile gets all its parts, in order.
#[test]
fn a_last_tpsot_equal_to_tnsot_raises_every_count() {
    let bytes = tile_parts(
        &two_tiles(),
        &[
            (0, 0, 2, vec![]),
            (1, 0, 2, vec![]),
            (0, 1, 2, vec![]),
            (1, 1, 2, vec![]),
            (0, 2, 2, vec![]),
            (1, 2, 2, vec![]),
        ],
    );
    let cs = parse(&bytes).expect("TPsot == TNsot on the last parts");
    assert_eq!(cs.tiles[0].data.as_ref(), &[0, 2, 4]);
    assert_eq!(cs.tiles[1].data.as_ref(), &[1, 3, 5]);
}

/// Tile-parts of different tiles may come in any order (A.4.2), and the tiles
/// still come out in index order, each with its own parts.
#[test]
fn tiles_whose_parts_arrive_out_of_order_come_out_in_index_order() {
    let bytes = tile_parts(
        &two_tiles(),
        &[(1, 0, 2, vec![]), (0, 0, 1, vec![]), (1, 1, 2, vec![])],
    );
    let cs = parse(&bytes).expect("tile 1 first, then tile 0");
    let tiles: Vec<_> = cs
        .tiles
        .iter()
        .map(|tile| (tile.index, tile.data.as_ref().to_vec()))
        .collect();
    assert_eq!(tiles, [(0, vec![1]), (1, vec![0, 2])]);
}

/// OpenJPEG looks for the extra part once, when the first tile has all the
/// parts it declares. A tile that completes later with an extra part is not
/// looked at, and its extra part is refused, as OpenJPEG refuses it.
#[test]
fn the_extra_part_is_looked_for_only_when_the_first_tile_completes() {
    let bytes = tile_parts(
        &two_tiles(),
        &[(0, 0, 1, vec![]), (1, 0, 1, vec![]), (1, 1, 1, vec![])],
    );
    let e = perr(&bytes);
    assert!(
        matches!(&e, Error::Codestream(m) if m.message().contains("tile-part 1 of a declared 1")),
        "got {e:?}"
    );
}

/// The correction needs the next part of the tile to have `TPsot == TNsot`.
/// One that declares a different count is refused, as before.
#[test]
fn an_extra_part_with_another_count_is_refused() {
    let bytes = tile_parts(&default_header(), &[(0, 0, 1, vec![]), (0, 1, 2, vec![])]);
    let e = perr(&bytes);
    assert!(
        matches!(&e, Error::Codestream(m) if m.message().contains("declares 2 tile-parts in one `SOT` and 1")),
        "got {e:?}"
    );
}

/// Once raised, every count is held to the parts that arrive: a tile that
/// carries only the parts it declared is now one short, and refused.
#[test]
fn a_raised_count_is_still_held_to_the_parts() {
    let bytes = tile_parts(
        &two_tiles(),
        &[(0, 0, 1, vec![]), (0, 1, 1, vec![]), (1, 0, 1, vec![])],
    );
    let e = perr(&bytes);
    assert!(
        matches!(&e, Error::Codestream(m) if m.message().contains("tile 1 declares 1 tile-part, 2 with the `TPsot == TNsot` correction, but carries 1")),
        "got {e:?}"
    );
}

/// The main header's COD and QCD restated in a later tile-part change nothing,
/// so they are accepted and dropped, as OpenJPEG reads them (it accepts a COD
/// in any tile-part header). BAP Image Systems writes them so.
#[test]
fn a_later_tile_part_may_restate_the_cod_and_qcd_in_force() {
    let restated = vec![
        seg(marker::COD, &cod_default(1)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ];
    let bytes = tile_parts(
        &default_header(),
        &[
            (0, 0, 3, vec![]),
            (0, 1, 3, restated.clone()),
            (0, 2, 3, restated),
        ],
    );
    let cs = parse(&bytes).expect("COD and QCD restated");
    assert_eq!(cs.tiles[0].header, TileHeader::default());
    assert_eq!(cs.tiles[0].data.as_ref(), &[0, 1, 2]);
}

/// A tile's own COD from its first part may be restated too.
#[test]
fn a_later_tile_part_may_restate_the_tiles_own_cod() {
    let own = seg(marker::COD, &cod_body(0, 0, 2, 0, 5, 4, 4, 0, 1)); // two layers
    let bytes = tile_parts(
        &default_header(),
        &[(0, 0, 2, vec![own.clone()]), (0, 1, 2, vec![own])],
    );
    let cs = parse(&bytes).expect("the tile's COD restated");
    assert_eq!(
        cs.tiles[0].header.overrides.cod.as_ref().map(|c| c.layers),
        Some(2)
    );
}

/// A refusal case: its name, the first part's markers, the later part's
/// markers, and what the error names.
type Refusal = (&'static str, Vec<Vec<u8>>, Vec<Vec<u8>>, &'static str);

/// The later part's markers, each refused because it differs from the value
/// in force, with what the error names.
fn later_part_refusals() -> Vec<Refusal> {
    let qcc = |index: u8, exponent: u8| {
        let mut body = vec![index];
        body.extend_from_slice(&qcd_none(2, &[exponent; 16]));
        seg(marker::QCC, &body)
    };
    vec![
        (
            "a COD with another layer count",
            vec![],
            vec![seg(marker::COD, &cod_body(0, 0, 2, 0, 5, 4, 4, 0, 1))],
            "a `COD` that differs",
        ),
        (
            "a QCD with other exponents",
            vec![],
            vec![seg(marker::QCD, &qcd_none(2, &[9; 16]))],
            "a `QCD` that differs",
        ),
        (
            "a COC with other code-blocks",
            vec![],
            vec![seg(marker::COC, &coc_body(&[0], 0, 5, 3, 3, 0, 1))],
            "a `COC` for component 0 that differs",
        ),
        (
            "a QCC with other exponents",
            vec![],
            vec![qcc(0, 9)],
            "a `QCC` for component 0 that differs",
        ),
        (
            // OpenJPEG would write the COD over the tile's COC; here the COC
            // wins. The two readings differ, so neither is guessed.
            "the main COD over a tile COC that differs from it",
            vec![seg(marker::COC, &coc_body(&[0], 0, 5, 3, 3, 0, 1))],
            vec![seg(marker::COD, &cod_default(1))],
            "a `COD` that differs",
        ),
        (
            "the main QCD over a tile QCC that differs from it",
            vec![qcc(0, 9)],
            vec![seg(marker::QCD, &qcd_none(2, &[8; 16]))],
            "a `QCD` that differs",
        ),
        (
            "the main COD where the tile's own COD differs",
            vec![seg(marker::COD, &cod_body(0, 0, 2, 0, 5, 4, 4, 0, 1))],
            vec![seg(marker::COD, &cod_default(1))],
            "a `COD` that differs",
        ),
        (
            "the main QCD where the tile's own QCD differs",
            vec![seg(marker::QCD, &qcd_none(2, &[9; 16]))],
            vec![seg(marker::QCD, &qcd_none(2, &[8; 16]))],
            "a `QCD` that differs",
        ),
        (
            "a COC that differs from the tile's own COD",
            vec![seg(marker::COD, &cod_body(0, 0, 1, 0, 5, 3, 3, 0, 1))],
            vec![seg(marker::COC, &coc_body(&[0], 0, 5, 4, 4, 0, 1))],
            "a `COC` for component 0 that differs",
        ),
        (
            "a COC that differs from the tile's own COC",
            vec![seg(marker::COC, &coc_body(&[0], 0, 5, 3, 3, 0, 1))],
            vec![seg(marker::COC, &coc_body(&[0], 0, 5, 4, 4, 0, 1))],
            "a `COC` for component 0 that differs",
        ),
        (
            "a QCC that differs from the tile's own QCD",
            vec![seg(marker::QCD, &qcd_none(2, &[9; 16]))],
            vec![qcc(0, 8)],
            "a `QCC` for component 0 that differs",
        ),
        (
            "a QCC that differs from the tile's own QCC",
            vec![qcc(0, 9)],
            vec![qcc(0, 8)],
            "a `QCC` for component 0 that differs",
        ),
    ]
}

/// A later part's COD, COC, QCD or QCC that differs from the value in force
/// is refused: the earlier parts are read under one value and the later ones
/// would name another, and which the encoder meant is not in the file.
#[test]
fn a_later_tile_part_that_changes_a_value_in_force_is_refused() {
    for (case, first, later, names) in later_part_refusals() {
        let bytes = tile_parts(&default_header(), &[(0, 0, 2, first), (0, 1, 2, later)]);
        let e = perr(&bytes);
        assert!(
            matches!(&e, Error::Codestream(m) if m.message().contains(names) && m.message().contains("tile 0")),
            "{case}: got {e:?}"
        );
    }
}

/// A COC or QCC restating its component's value is accepted, whether that
/// value comes from the main header, the tile's COD/QCD, or its own COC/QCC.
#[test]
fn a_later_tile_part_may_restate_a_coc_or_qcc_in_force() {
    let qcc = |exponent: u8| {
        let mut body = vec![0];
        body.extend_from_slice(&qcd_none(2, &[exponent; 16]));
        seg(marker::QCC, &body)
    };
    let coc = |xcb: u8| seg(marker::COC, &coc_body(&[0], 0, 5, xcb, xcb, 0, 1));
    for (first, later) in [
        // From the main header.
        (vec![], vec![coc(4), qcc(8)]),
        // From the tile's own COD and QCD.
        (
            vec![
                seg(marker::COD, &cod_body(0, 0, 1, 0, 5, 3, 3, 0, 1)),
                seg(marker::QCD, &qcd_none(2, &[9; 16])),
            ],
            vec![coc(3), qcc(9)],
        ),
        // From the tile's own COC and QCC.
        (vec![coc(3), qcc(9)], vec![coc(3), qcc(9)]),
    ] {
        let bytes = tile_parts(&default_header(), &[(0, 0, 2, first), (0, 1, 2, later)]);
        parse(&bytes).expect("a COC and QCC restated");
    }
}

/// A main-header COC makes a component code other than the main COD says, so
/// a later COD restating the main COD would change it in OpenJPEG's reading
/// and is refused. A main QCC does the same to a later QCD. Without the main
/// COC or QCC, the same restatement is accepted.
#[test]
fn a_restated_main_cod_or_qcd_over_a_main_coc_or_qcc_is_refused() {
    let mut qcc = vec![1];
    qcc.extend_from_slice(&qcd_none(2, &[9; 16]));
    for (extra, later, names) in [
        (
            seg(marker::COC, &coc_body(&[1], 0, 5, 3, 3, 0, 1)),
            seg(marker::COD, &cod_default(1)),
            "a `COD` that differs",
        ),
        (
            seg(marker::QCC, &qcc),
            seg(marker::QCD, &qcd_none(2, &[8; 16])),
            "a `QCD` that differs",
        ),
    ] {
        let mut header = vec![
            seg(marker::SIZ, &siz_body(2, &[(7, 1, 1); 2])),
            seg(marker::COD, &cod_default(1)),
            seg(marker::QCD, &qcd_none(2, &[8; 16])),
        ];
        let parts = [(0, 0, 2, vec![]), (0, 1, 2, vec![later])];
        parse(&tile_parts(&header, &parts)).expect("no main COC or QCC");
        header.push(extra);
        let e = perr(&tile_parts(&header, &parts));
        assert!(
            matches!(&e, Error::Codestream(m) if m.message().contains(names)),
            "got {e:?}"
        );
    }
}

/// RGN is not among the markers a later part may restate: it stays refused.
#[test]
fn a_later_tile_part_rgn_is_still_refused() {
    let later = vec![seg(marker::RGN, &rgn_body(&[0], 0, 0))];
    let bytes = tile_parts(&default_header(), &[(0, 0, 2, vec![]), (0, 1, 2, later)]);
    assert!(
        matches!(perr(&bytes), Error::Codestream(m) if m.message().contains("other than the first"))
    );
}

/// PPM's payload frames one packet-header chunk per tile-part with a 4-byte
/// `Nppm` length (A.7.4). `decode_ppm_chunks` strips the lengths and returns the
/// per-tile-part chunks, in `Zppm` order, joining markers so a chunk's bytes
/// can continue in the next marker — the same bytes an inline codestream would carry
/// as each tile-part's packet headers, which is why a PPM stream decodes to the
/// same packets as its inline equivalent (proven end-to-end by `p1_03`/`p1_05`).
#[test]
fn ppm_chunks_split_by_nppm_across_markers() {
    // Two tile-parts in one marker: Nppm 1 then Nppm 2.
    let one = decode_ppm_chunks(vec![(0, vec![0, 0, 0, 1, 0xAA, 0, 0, 0, 2, 0xBB, 0xCC])]).unwrap();
    assert_eq!(one, vec![vec![0xAA], vec![0xBB, 0xCC]]);

    // The chunk of Nppm=3 straddles two markers; joined in Zppm order (given
    // out of order).
    let split =
        decode_ppm_chunks(vec![(1, vec![0xBB, 0xCC]), (0, vec![0, 0, 0, 3, 0xAA])]).unwrap();
    assert_eq!(split, vec![vec![0xAA, 0xBB, 0xCC]]);

    // A zero-length chunk is a tile-part that carries no packet headers.
    assert_eq!(
        decode_ppm_chunks(vec![(0, vec![0, 0, 0, 0])]).unwrap(),
        vec![Vec::<u8>::new()]
    );

    // No PPM markers: no chunks.
    assert_eq!(decode_ppm_chunks(vec![]).unwrap(), Vec::<Vec<u8>>::new());
}

/// A malformed PPM payload — a duplicate `Zppm`, an `Nppm` the payload cannot
/// satisfy, or a trailing fragment too short to be a length — is a codestream
/// error, not a wrong decode.
#[test]
fn ppm_chunks_reject_malformed_framing() {
    // Nppm=5 but only one byte follows.
    assert!(matches!(
        decode_ppm_chunks(vec![(0, vec![0, 0, 0, 5, 0xAA])]),
        Err(Error::Codestream(_))
    ));
    // Three trailing bytes: too short for a 4-byte Nppm.
    assert!(matches!(
        decode_ppm_chunks(vec![(0, vec![0, 0, 0])]),
        Err(Error::Codestream(_))
    ));
    // Two markers share Zppm 0.
    assert!(matches!(
        decode_ppm_chunks(vec![(0, vec![0, 0, 0, 0]), (0, vec![0, 0, 0, 0])]),
        Err(Error::Codestream(_))
    ));
    // A marker that ends inside an `Nppm` field (A.7.4), at each byte of it,
    // and with the field across three markers: `Marker`, naming the marker.
    for cut in 1..4 {
        let nppm = [0u8, 0, 0, 1];
        let markers = vec![
            (0, vec![0, 0, 0, 1, 0xAA]),
            (1, nppm[..cut].to_vec()),
            (2, [&nppm[cut..], &[0xBB]].concat()),
        ];
        let e = decode_ppm_chunks(markers).unwrap_err();
        let bytes = if cut == 1 { "byte" } else { "bytes" };
        let want = format!("`PPM` with `Zppm` 1 ends {cut} {bytes} into an `Nppm` field");
        assert!(
            matches!(&e, Error::Marker(m) if m.message().starts_with(&want)),
            "cut {cut}: {e:?}"
        );
    }
    let three = vec![(0, vec![0, 0]), (1, vec![0]), (2, vec![1, 0xAA])];
    assert!(matches!(
        decode_ppm_chunks(three),
        Err(Error::Marker(m)) if m.message().starts_with("`PPM` with `Zppm` 0 ends 2 bytes")
    ));
    // The last `Nppm`, split across two markers, ending the payload: its 4
    // bytes are all there, so it is the split, not an overrun.
    let last = vec![(0, vec![0; 6]), (1, vec![0; 2])];
    let e = decode_ppm_chunks(last).unwrap_err();
    assert!(
        matches!(&e, Error::Marker(m)
            if m.message().starts_with("`PPM` with `Zppm` 0 ends 2 bytes into an `Nppm` field")),
        "{e:?}"
    );
}

/// PPT moves the tile's packet headers into the tile-part header (A.7.5): it
/// parses into the tile's packed-header buffer, ordered by `Zppt`, and the
/// tile-part data is only the packet bodies. Two PPT markers, out of Zppt order,
/// stitch back in order.
#[test]
fn tile_part_ppt_collects_the_packed_headers() {
    let data = [0xBB, 0xBB];
    // Zppt 1 carries `[0xCD]`, Zppt 0 carries `[0xAB]`; the buffer is `AB CD`.
    let ppt1 = seg(marker::PPT, &[1, 0xCD]);
    let ppt0 = seg(marker::PPT, &[0, 0xAB]);
    let psot = (12 + ppt1.len() + ppt0.len() + 2 + data.len()) as u32;

    let mut bytes = be16(marker::SOC).to_vec();
    for part in default_header() {
        bytes.extend_from_slice(&part);
    }
    bytes.extend_from_slice(&synth::sot(0, psot, 0, 1));
    bytes.extend_from_slice(&ppt1);
    bytes.extend_from_slice(&ppt0);
    bytes.extend_from_slice(&be16(marker::SOD));
    bytes.extend_from_slice(&data);
    bytes.extend_from_slice(&be16(marker::EOC));

    let cs = parse(&bytes).expect("PPT parses");
    assert_eq!(cs.tiles[0].packed_headers, vec![0xAB, 0xCD]);
    assert_eq!(cs.tiles[0].data.as_ref(), &data[..]);
}

/// A `Zppt` repeated across a tile-part's PPT markers is a malformed header.
#[test]
fn tile_part_duplicate_zppt_is_a_codestream_error() {
    let data = [0xBB];
    let a = seg(marker::PPT, &[0, 0x11]);
    let b = seg(marker::PPT, &[0, 0x22]); // Zppt 0 again
    let psot = (12 + a.len() + b.len() + 2 + data.len()) as u32;

    let mut bytes = be16(marker::SOC).to_vec();
    for part in default_header() {
        bytes.extend_from_slice(&part);
    }
    bytes.extend_from_slice(&synth::sot(0, psot, 0, 1));
    bytes.extend_from_slice(&a);
    bytes.extend_from_slice(&b);
    bytes.extend_from_slice(&be16(marker::SOD));
    bytes.extend_from_slice(&data);
    bytes.extend_from_slice(&be16(marker::EOC));

    assert!(matches!(perr(&bytes), Error::Codestream(_)));
}

/// TLM is main-header-only (A.7.1) and SOP/EPH belong after SOD, so meeting
/// one in a tile-part header is a malformed codestream — unlike the QCC above,
/// which is legal there and merely outside the subset.
#[test]
fn structurally_illegal_tile_header_marker_is_codestream() {
    let data = [1, 2];
    for illegal in [seg(marker::TLM, &[0, 0x60]), seg(marker::SOP, &[0, 0])] {
        let psot = (12 + illegal.len() + 2 + data.len()) as u32;
        let mut bytes = be16(marker::SOC).to_vec();
        for part in default_header() {
            bytes.extend_from_slice(&part);
        }
        bytes.extend_from_slice(&synth::sot(0, psot, 0, 1));
        bytes.extend_from_slice(&illegal);
        bytes.extend_from_slice(&be16(marker::SOD));
        bytes.extend_from_slice(&data);
        bytes.extend_from_slice(&be16(marker::EOC));

        assert!(matches!(perr(&bytes), Error::Codestream(_)));
    }
}

/// A tile-part header that meets bytes that are no marker at all has lost
/// sync, which is damage. A marker it does not read is not (see the reject
/// matrix).
#[test]
fn a_non_marker_in_a_tile_part_header_is_codestream() {
    for code in [0x1234u16, 0xFF00, 0xFFFF] {
        let bytes = assemble_with_tile_markers(&default_header(), &[be16(code).to_vec()], &[0]);
        let e = perr(&bytes);
        assert!(
            matches!(&e, Error::Codestream(m) if m.message().contains("expected a marker")),
            "{code:#06X}: got {e:?}"
        );
    }
}

/// A tile-part header gives a marker it does not read the variant the main
/// header gives (#563): a Part 2 marker and an unrecognized one are
/// `Unsupported`, and so is a reserved segment-less one, which A.1.3 has a
/// decoder skip but OpenJPEG 2.5.0 refuses there. The messages say which.
#[test]
fn a_tile_part_header_maps_an_unread_marker_as_the_main_header_does() {
    for (code, says) in [
        (marker::MCC, "Part 2"),
        (0xFF7F, "unrecognized"),
        (0xFF30, "reserved"),
        (0xFF3F, "reserved"),
    ] {
        let tile = if marker::has_segment(code) {
            seg(code, &[0, 0])
        } else {
            be16(code).to_vec()
        };
        let in_tile = perr(&assemble_with_tile_markers(
            &default_header(),
            &[tile],
            &[0],
        ));
        assert!(
            matches!(&in_tile, Error::Unsupported(m) if m.message().contains(says)),
            "{code:#06X} in a tile-part header: got {in_tile:?}"
        );
        if code != 0xFF30 && code != 0xFF3F {
            let in_main = err(&header_with(&seg(code, &[0, 0])));
            assert!(
                matches!(in_main, Error::Unsupported(_)),
                "{code:#06X} in the main header: got {in_main:?}"
            );
        }
    }
}

/// Every Part 2 marker is named in the message, in either header, and stays
/// `Unsupported` (#579). `DCO`, `VMS`, `DFS`, `ADS` and `ATK` sit outside the
/// `MCT..=CBD` run and were once reported as an unrecognized code.
#[test]
fn each_part_2_marker_is_named_in_the_message() {
    for (name, code) in [
        ("DCO", 0xFF70u16),
        ("VMS", 0xFF71),
        ("DFS", 0xFF72),
        ("ADS", 0xFF73),
        ("MCT", 0xFF74),
        ("MCC", 0xFF75),
        ("NLT", 0xFF76),
        ("MCO", 0xFF77),
        ("CBD", 0xFF78),
        ("ATK", 0xFF79),
    ] {
        let named = format!("`{name}` ({code:#06X}) is a JPEG 2000 Part 2 marker");
        let in_main = err(&header_with(&seg(code, &[0, 0])));
        assert!(
            matches!(&in_main, Error::Unsupported(m) if m.message().contains(&named)),
            "{name} in the main header: got {in_main:?}"
        );
        let in_tile = perr(&assemble_with_tile_markers(
            &default_header(),
            &[seg(code, &[0, 0])],
            &[0],
        ));
        assert!(
            matches!(&in_tile, Error::Unsupported(m) if m.message().contains(&named)),
            "{name} in a tile-part header: got {in_tile:?}"
        );
    }
}

/// A damaged length in a tile-part header can step past `SOD` into the
/// packet data, where `0xFF` and a byte below `0x90` may follow each other.
/// Read there, such a pair is damage, not a marker this decoder does not
/// read: a code is `Unsupported` only when the markers go on from it to a
/// `SOD` within the tile-part.
#[test]
fn a_length_that_runs_into_the_packet_data_is_codestream() {
    // The `COM` declares 6 bytes and holds 4, so it swallows the `SOD`, and
    // the next code is read from the data: reserved, unrecognized, Part 2.
    let com = vec![0xFF, 0x64, 0x00, 0x06, 0xAA, 0xBB];
    for data in [
        vec![0xFF, 0x3A, 0x01, 0x02],
        vec![0xFF, 0x4D, 0x12, 0x34],
        vec![0xFF, 0x75, 0x00, 0x40],
    ] {
        let bytes =
            assemble_with_tile_markers(&default_header(), std::slice::from_ref(&com), &data);
        crate::fuzz::tile_parts_walks_agree(&bytes);
        let e = perr(&bytes);
        assert!(
            matches!(&e, Error::Codestream(m) if m.message().contains("not followed by marker segments")),
            "{data:02X?}: got {e:?}"
        );
    }

    // Markers that reach `SOD` only past the tile-part's `Psot`.
    let mut sot = synth::sot(0, 12 + 4 + 1, 0, 1);
    sot.extend_from_slice(&seg(0xFF7F, &[]));
    let bytes = assemble(&default_header(), &sot, &[0, 0], true);
    let e = perr(&bytes);
    assert!(
        matches!(&e, Error::Codestream(m) if m.message().contains("not followed by marker segments")),
        "got {e:?}"
    );
}

/// The review's repro of the case above, on a real file: a `COM` added to
/// each of the first tile-part headers of `tiles_multipart_lossless.j2k`
/// (`Psot` grown to hold its 4 bytes), at every length that runs it past
/// `SOD`. None reads as `Unsupported`, and among them the `COM` ends on a
/// reserved code (`0xFF3A`) and on an unrecognized one (`0xFF4D`).
#[test]
fn a_com_run_past_sod_in_a_real_file_is_never_unsupported() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/tiles_multipart_lossless.j2k");
    let file = std::fs::read(path).unwrap();
    let (_, mut at, _) = parse_main_header(&file).unwrap();
    let mut sots = Vec::new();
    while read_u16(&file, at) == Some(marker::SOT) && sots.len() < 4 {
        sots.push(at);
        let psot = u32::from_be_bytes(file[at + 6..at + 10].try_into().unwrap());
        at += psot as usize;
    }
    let (mut reserved, mut unrecognized) = (0, 0);
    for &sot in &sots {
        let psot = u32::from_be_bytes(file[sot + 6..sot + 10].try_into().unwrap());
        for length in 4..=255u8 {
            let mut bytes = file[..sot + 12].to_vec();
            bytes[sot + 6..sot + 10].copy_from_slice(&(psot + 4).to_be_bytes());
            bytes.extend_from_slice(&[0xFF, 0x64, 0, length]);
            bytes.extend_from_slice(&file[sot + 12..]);
            // Where the `COM` ends, the next code is read.
            match read_u16(&bytes, sot + 12 + 2 + usize::from(length)) {
                Some(code) if marker::RESERVED_NO_SEGMENT.contains(&code) => reserved += 1,
                Some(0xFF4D) => unrecognized += 1,
                _ => {}
            }
            crate::fuzz::tile_parts_walks_agree(&bytes);
            if let Err(e) = parse(&bytes) {
                assert!(
                    !matches!(e, Error::Unsupported(_)),
                    "COM of length {length} in the tile-part at {sot}: got {e:?}"
                );
            }
        }
    }
    assert!(
        reserved > 0 && unrecognized > 0,
        "{reserved} {unrecognized}"
    );
}

/// A `PPT` that carries only its `Zppt` (`Lppt` 3) is too short for its
/// fields, `Zppt` and at least one byte of `Ippt`: `Marker`, beside a `PPM`
/// or not. `FF61 0003 00` added to `packed_overrun/ppm_whole.j2k` is refused
/// so with `strict` on and off. OpenJPEG 2.5.0 refuses both files ("Error
/// reading PPT marker"), checking the length before the `PPM`.
#[test]
fn a_ppt_of_lppt_3_is_marker() {
    let lppt_3 = |header: Vec<Vec<Vec<u8>>>| {
        assemble_with_tile_markers(&header.concat(), &[seg(marker::PPT, &[0])], &[0])
    };
    let ppm = vec![seg(marker::PPM, &[0, 0, 0, 0, 1, 0])];
    for bytes in [
        lppt_3(vec![default_header(), ppm.clone()]),
        lppt_3(vec![default_header()]),
    ] {
        crate::fuzz::tile_parts_walks_agree(&bytes);
        let e = perr(&bytes);
        assert!(
            matches!(&e, Error::Marker(m) if m.message().contains("`Lppt` must be at least 4")),
            "got {e:?}"
        );
    }
    // One byte of `Ippt` beside the `PPM` is the two packed-header places.
    let bytes = assemble_with_tile_markers(
        &[default_header(), ppm].concat(),
        &[seg(marker::PPT, &[0, 0])],
        &[0],
    );
    crate::fuzz::tile_parts_walks_agree(&bytes);
    let e = perr(&bytes);
    assert!(
        matches!(&e, Error::Codestream(m) if m.message().contains("both `PPM` and `PPT`")),
        "got {e:?}"
    );

    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/packed_overrun/ppm_whole.j2k");
    let file = std::fs::read(path).unwrap();
    let (_, sot, _) = parse_main_header(&file).unwrap();
    let psot = u32::from_be_bytes(file[sot + 6..sot + 10].try_into().unwrap());
    let mut bytes = file[..sot + 12].to_vec();
    bytes[sot + 6..sot + 10].copy_from_slice(&(psot + 5).to_be_bytes());
    bytes.extend_from_slice(&[0xFF, 0x61, 0x00, 0x03, 0x00]);
    bytes.extend_from_slice(&file[sot + 12..]);
    assert!(crate::decode(&file).is_ok());
    crate::fuzz::tile_parts_walks_agree(&bytes);
    for strict in [true, false] {
        let e = crate::decode_with(&bytes, &crate::DecodeOptions::default().with_strict(strict))
            .expect_err("a PPT of Lppt 3");
        assert!(
            matches!(&e, Error::Marker(m) if m.message().contains("`Lppt` must be at least 4")),
            "strict {strict}: got {e:?}"
        );
    }
}

/// A `PPM` record whose `Nppm`, or the chunk it counts, runs past the joined
/// `PPM` payload is `Codestream`, with its own message: the segments are
/// whole, so this is not a segment too short for its fields.
#[test]
fn a_ppm_chunk_past_the_ppm_payload_is_codestream() {
    for body in [vec![0u8, 0, 0, 0, 9, 0xC4], vec![0u8, 0, 0, 0]] {
        let bytes = assemble_with_tile_markers(
            &[default_header(), vec![seg(marker::PPM, &body)]].concat(),
            &[],
            &[0],
        );
        let e = err(&bytes);
        assert!(
            matches!(&e, Error::Codestream(m)
                if m.message() == "a `PPM` packet-header chunk runs past the `PPM` payload"),
            "{body:?}: {e:?}"
        );
    }
}

/// A `PPM` that carries only its `Zppm` (`Lppm` 3) is too short for its
/// fields: `Marker`, as OpenJPEG 2.5.0 refuses it ("Error reading PPM
/// marker"). Such a `PPM` gives no packet-header chunk, so with it refused a
/// `PPM` present always gives a chunk, and a `PPT` beside one is never
/// taken for a codestream without `PPM`. A `PPM` of `Lppm` 2 has no `Zppm`
/// and is `Marker` too.
#[test]
fn a_ppm_of_lppm_3_is_marker() {
    for (ppm, ppt) in [
        (vec![seg(marker::PPM, &[0])], vec![]),
        (
            vec![seg(marker::PPM, &[0])],
            vec![seg(marker::PPT, &[0, 0])],
        ),
        (
            vec![
                seg(marker::PPM, &[0, 0, 0, 0, 1, 0]),
                seg(marker::PPM, &[1]),
            ],
            vec![],
        ),
    ] {
        let bytes = assemble_with_tile_markers(&[default_header(), ppm].concat(), &ppt, &[0]);
        let e = err(&bytes);
        assert!(
            matches!(&e, Error::Marker(m) if m.message().contains("`Lppm` must be at least 4")),
            "got {e:?}"
        );
    }
    let bytes = assemble_with_tile_markers(
        &[default_header(), vec![seg(marker::PPM, &[])]].concat(),
        &[],
        &[0],
    );
    let e = err(&bytes);
    assert!(
        matches!(&e, Error::Marker(m) if m.message() == "truncated marker segment"),
        "got {e:?}"
    );
}

/// The color-transform rule holds for a tile's resolved coding too: a tile
/// `COC` that moves component 1 off the main header's 9/7 makes the
/// transform undefined in that tile, and the error names the tile.
#[test]
fn a_tile_coc_that_mixes_the_color_wavelets_is_marker() {
    let header = vec![
        seg(marker::SIZ, &siz_body(3, &[(7, 1, 1); 3])),
        seg(marker::COD, &cod_body(0, 0, 1, 1, 5, 4, 4, 0, 0)), // mct = 1, 9/7
        seg(marker::QCD, &qcd_expounded(2, &[(8, 0); 16])),
    ];
    let bytes = assemble_with_tile_markers(
        &header,
        &[seg(marker::COC, &coc_body(&[1], 0, 5, 4, 4, 0, 1))], // component 1 → 5/3
        &[0],
    );
    crate::fuzz::tile_parts_walks_agree(&bytes);
    let e = perr(&bytes);
    assert!(
        matches!(&e, Error::Marker(m) if m.message().starts_with("in tile 0, the color transform")),
        "got {e:?}"
    );
}

#[test]
fn psot_overrun_is_codestream() {
    let data = [1, 2];
    let sot = synth::sot(0, 9999, 0, 1); // Psot far past the buffer
    let bytes = assemble(&default_header(), &sot, &data, true);
    assert!(matches!(perr(&bytes), Error::Codestream(_)));
}

#[test]
fn missing_eoc_is_codestream() {
    let data = [1, 2];
    let sot = synth::sot(0, psot_for(&data), 0, 1);
    let bytes = assemble(&default_header(), &sot, &data, false); // no EOC
    assert!(matches!(perr(&bytes), Error::Codestream(_)));
}

#[test]
fn psot_zero_without_eoc_loses_two_bytes_but_parses() {
    let data = [1, 2, 3];
    let sot = synth::sot(0, 0, 0, 1);
    let bytes = assemble(&default_header(), &sot, &data, false);
    // The last two bytes are taken for the EOC, as in OpenJPEG.
    let cs = parse(&bytes).expect("parse");
    assert_eq!(cs.tiles[0].data.as_ref(), &data[..1]);
}

#[test]
fn psot_zero_with_one_byte_after_sod_is_codestream() {
    let sot = synth::sot(0, 0, 0, 1);
    let bytes = assemble(&default_header(), &sot, &[7], false);
    assert!(matches!(perr(&bytes), Error::Codestream(_)));
}

#[test]
fn truncated_sot_is_codestream() {
    let mut bytes = be16(marker::SOC).to_vec();
    for part in default_header() {
        bytes.extend_from_slice(&part);
    }
    bytes.extend_from_slice(&be16(marker::SOT));
    bytes.extend_from_slice(&be16(10)); // Lsot promises 8 body bytes
    bytes.extend_from_slice(&[0, 0]); // only 2 are present
    assert!(matches!(perr(&bytes), Error::Codestream(_)));
}

// --- per-component SIZ geometry (issue #56) -------------------------------

/// A valid header carrying `comps` components, for exercising `decode_siz`
/// directly: `parse_main_header` rejects anything but one component.
fn siz_of(csiz: u16, comps: &[(u8, u8, u8)]) -> Siz {
    let body = siz_body(csiz, comps);
    decode_siz(Cursor::new(&body)).expect("SIZ parses")
}

#[test]
fn multi_component_siz_parses_every_component() {
    // 3 components: 8-bit unsigned, 12-bit signed, 1-bit unsigned.
    let siz = siz_of(3, &[(7, 1, 1), (0x80 | 11, 1, 1), (0, 1, 1)]);
    assert_eq!(
        siz.components,
        vec![
            SizComponent {
                bit_depth: 8,
                signed: false,
                x_sampling: 1,
                y_sampling: 1
            },
            SizComponent {
                bit_depth: 12,
                signed: true,
                x_sampling: 1,
                y_sampling: 1
            },
            SizComponent {
                bit_depth: 1,
                signed: false,
                x_sampling: 1,
                y_sampling: 1
            },
        ]
    );
    // Unit sub-sampling: every component covers the whole image area.
    assert_eq!(siz.image_extent_at(0), (512, 256));
    for i in 0..3 {
        assert_eq!(siz.component_extent(i), Some((512, 256)));
    }
    assert_eq!(siz.component_extent(3), None);
}

#[test]
fn subsampled_siz_derives_each_component_extent() {
    // Image is 512x256 at the origin; the four classic sub-sampling factors.
    let siz = siz_of(4, &[(7, 1, 1), (7, 2, 1), (7, 1, 2), (7, 2, 2)]);
    assert_eq!(siz.image_extent_at(0), (512, 256));
    assert_eq!(siz.component_extent(0), Some((512, 256)));
    assert_eq!(siz.component_extent(1), Some((256, 256)));
    assert_eq!(siz.component_extent(2), Some((512, 128)));
    assert_eq!(siz.component_extent(3), Some((256, 128)));
}

#[test]
fn component_extent_ceils_each_edge_separately() {
    // The spec subtracts two ceilings; it does not ceil the difference. With
    // Xsiz=9, XOsiz=1 and XRsiz=2 the two forms disagree:
    //   ceil(9/2) - ceil(1/2) = 5 - 1 = 4   (the standard)
    //   ceil((9 - 1)/2)       = 4           (agrees here)
    // but at XOsiz=3 they diverge:
    //   ceil(9/2) - ceil(3/2) = 5 - 2 = 3   (the standard)
    //   ceil((9 - 3)/2)       = 3           (agrees)
    // and at Xsiz=8, XOsiz=1:
    //   ceil(8/2) - ceil(1/2) = 4 - 1 = 3   (the standard)
    //   ceil((8 - 1)/2)       = 4           (wrong)
    let mut siz = siz_of(1, &[(7, 2, 2)]);
    siz.x_size = 8;
    siz.y_size = 8;
    siz.x_offset = 1;
    siz.y_offset = 1;
    assert_eq!(siz.component_extent(0), Some((3, 3)));
    assert_eq!(siz.image_extent_at(0), (7, 7));
}

#[test]
fn too_many_components_is_marker() {
    // Csiz above the Table A-9 limit of 16384, without the body to match: the
    // count is rejected before any allocation is sized from it.
    let body = siz_body(markers::MAX_COMPONENTS + 1, &[]);
    assert!(matches!(
        decode_siz(Cursor::new(&body)),
        Err(Error::Marker(_))
    ));
}

#[test]
fn component_record_count_must_match_csiz() {
    // Csiz claims 2 components but only one 3-byte record follows.
    let body = siz_body(2, &[(7, 1, 1)]);
    assert!(matches!(
        decode_siz(Cursor::new(&body)),
        Err(Error::Marker(_))
    ));
}

#[test]
fn zero_sub_sampling_factor_is_marker() {
    for comp in [(7, 0, 1), (7, 1, 0)] {
        let body = siz_body(1, &[comp]);
        assert!(
            matches!(decode_siz(Cursor::new(&body)), Err(Error::Marker(_))),
            "{comp:?} should reject"
        );
    }
}

#[test]
fn bit_depth_above_38_is_marker() {
    // Ssiz low 7 bits are depth-1: 37 -> depth 38 (the Table A-11 limit), 38 -> 39.
    assert_eq!(siz_of(1, &[(37, 1, 1)]).components[0].bit_depth, 38);
    let body = siz_body(1, &[(38, 1, 1)]);
    assert!(matches!(
        decode_siz(Cursor::new(&body)),
        Err(Error::Marker(_))
    ));
    // The sign bit must not be mistaken for depth.
    assert_eq!(siz_of(1, &[(0x80 | 37, 1, 1)]).components[0].bit_depth, 38);
    assert!(siz_of(1, &[(0x80 | 37, 1, 1)]).components[0].signed);
}

/// A 4096x4096 SIZ carrying `count` unit-sampled 8-bit components. One such
/// component sits inside the decode guard; enough of them do not.
fn many_component_siz(count: u16) -> Vec<u8> {
    let mut body = siz_geom(4096, 4096, 0, 0, 4096, 4096, 0, 0);
    body.truncate(body.len() - 5); // drop the Csiz and its one component record
    body.extend_from_slice(&be16(count));
    for _ in 0..count {
        body.extend_from_slice(&[7, 1, 1]);
    }
    body
}

#[test]
fn many_components_exceed_the_sample_budget() {
    // Each component is reconstructed into its own buffer, so the guard bounds
    // the *sum* of the component areas. A 4096x4096 image is well inside the
    // single-component guard; a hundred of its components are not.
    let bytes = codestream(&[
        seg(marker::SIZ, &many_component_siz(100)),
        seg(marker::COD, &cod_default(1)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]);
    let header = parse_main_header(&bytes).unwrap().0;
    let cap = crate::samples::cap(&crate::SampleLimit::Default, 0);
    let e = crate::samples::check_codestream(&header.siz, 0, cap).unwrap_err();
    assert!(
        matches!(&e, Error::Limit(m) if m.message().starts_with("a decode of 100 components needs 1677721600 samples")),
        "got {e:?}"
    );

    // One component of the same image stays inside the guard.
    let bytes = codestream(&[
        seg(marker::SIZ, &siz_geom(4096, 4096, 0, 0, 4096, 4096, 0, 0)),
        seg(marker::COD, &cod_default(1)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]);
    assert!(parse_main_header(&bytes).is_ok());
}

// --- main-header marker walk (issue #56) ----------------------------------

/// A valid single-component header with `extra` spliced in before the SOT.
fn header_with(extra: &[u8]) -> Vec<u8> {
    let mut bytes = be16(marker::SOC).to_vec();
    bytes.extend_from_slice(&seg(marker::SIZ, &one_component()));
    bytes.extend_from_slice(&seg(marker::COD, &cod_default(1)));
    bytes.extend_from_slice(&seg(marker::QCD, &qcd_none(2, &[8; 16])));
    bytes.extend_from_slice(extra);
    bytes.extend_from_slice(&be16(marker::SOT));
    bytes
}

#[test]
fn reserved_markers_carry_no_segment() {
    // 0xFF30..=0xFF3F stand alone. A walker that reads a length after one of
    // them swallows the SOT that follows. p0_02 has 0xFF30 in its main header.
    for code in [0xFF30u16, 0xFF37, 0xFF3F] {
        let bytes = header_with(&be16(code));
        parse_main_header(&bytes).unwrap_or_else(|e| panic!("{code:#06X} should walk: {e:?}"));
    }
    // Several in a row, and adjacent to other segments.
    let mut extra = be16(0xFF30).to_vec();
    extra.extend_from_slice(&be16(0xFF3F));
    extra.extend_from_slice(&seg(marker::COM, b"note"));
    extra.extend_from_slice(&be16(0xFF31));
    assert!(parse_main_header(&header_with(&extra)).is_ok());
}

/// An unknown marker is *walked* by its length — that is what lets the header be
/// traversed — but the decoder will not decode past it. Every marker code is
/// allocated by some part of the standard, and an unknown one may change what
/// the packet data means, so silently ignoring it would risk a wrong image.
#[test]
fn unknown_marker_segments_are_walked_then_reported_unsupported() {
    // Codes this decoder names — the Part 2 block (0xFF70..=0xFF79) among them —
    // reject under their own message, checked in the reject matrix. These are the
    // ones it genuinely does not recognize, which the walk must still step over.
    for code in [
        0xFF01u16, // no part of the standard we implement
        0xFF2F,    // just below the reserved segment-less range
        0xFF40,    // just above it
        0xFF6F,    // just below the Part 2 block
        0xFF7A,    // just above the Part 2 block
    ] {
        let bytes = header_with(&seg(code, &[1, 2, 3, 4]));

        // The walk locates it and keeps going: the SOT after it is still found.
        let (segments, _) =
            walk_main_header(&bytes).unwrap_or_else(|e| panic!("{code:#06X}: {e:?}"));
        assert!(
            segments.iter().any(|s| s.code == code),
            "{code:#06X} located"
        );

        // Interpreting the header then refuses to guess what it meant.
        let e = err(&bytes);
        assert!(
            matches!(&e, Error::Unsupported(m) if m.message().contains("unrecognized")),
            "{code:#06X}: got {e:?}",
        );
    }
}

#[test]
fn a_non_marker_where_a_marker_belongs_is_codestream() {
    // Every marker's high byte is 0xFF; anything else means we have lost sync.
    let bytes = header_with(&[0x12, 0x34]);
    assert!(matches!(err(&bytes), Error::Codestream(_)));
}

/// PPT, SOP and EPH are decoded where Table A.2 allows them: a tile-part
/// header, the packet data, and the packed headers. In the main header each
/// is a malformed codestream, as PLT is, and the message names the marker
/// rather than calling it a feature not decoded.
#[test]
fn packet_markers_in_the_main_header_are_codestream() {
    for code in [marker::PPT, marker::SOP] {
        let e = err(&header_with(&seg(code, &[0, 0])));
        assert!(
            matches!(&e, Error::Codestream(m)
                if m.message() == format!("{} is not permitted in the main header", marker::describe(code))),
            "{code:#06X}: got {e:?}"
        );
    }
    // EPH carries no segment, so it is spliced in bare.
    let e = err(&header_with(&be16(marker::EPH)));
    assert!(
        matches!(&e, Error::Codestream(m) if m.message().contains("`EPH` (0xFF92) is not permitted")),
        "got {e:?}"
    );
}

#[test]
fn duplicate_siz_is_codestream() {
    let bytes = header_with(&seg(marker::SIZ, &one_component()));
    assert!(matches!(err(&bytes), Error::Codestream(_)));
}

#[test]
fn a_second_soc_in_the_main_header_is_codestream() {
    let bytes = header_with(&be16(marker::SOC));
    assert!(matches!(err(&bytes), Error::Codestream(_)));
}

/// A segment-less marker costs two input bytes but one located-segment record,
/// so a run of them must not grow the list without bound.
#[test]
fn too_many_marker_segments_is_codestream() {
    let mut extra = Vec::new();
    for _ in 0..=MAX_MAIN_HEADER_SEGMENTS {
        extra.extend_from_slice(&be16(0xFF30));
    }
    let bytes = header_with(&extra);
    assert!(matches!(err(&bytes), Error::Codestream(_)));

    // One under the cap still walks (the three real segments plus the run).
    let mut extra = Vec::new();
    for _ in 0..MAX_MAIN_HEADER_SEGMENTS - 4 {
        extra.extend_from_slice(&be16(0xFF30));
    }
    assert!(parse_main_header(&header_with(&extra)).is_ok());
}

// --- corpus cross-check against the opj_dump oracle (issue #56) ------------

fn corpus_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/conformance")
}

/// Read a `.pgx` reference image's declared dimensions from its header line.
///
/// The full reader lives in `tests/conformance_part4.rs`; here we only need the
/// trailing `<width> <height>`, which is the last two whitespace-separated
/// tokens of the first line whatever the sign is spelled like.
fn pgx_extent(path: &std::path::Path) -> (u32, u32) {
    let bytes = std::fs::read(path).expect("read reference");
    let end = bytes.iter().position(|&b| b == b'\n').expect("header line");
    let header = std::str::from_utf8(&bytes[..end]).expect("ASCII header");
    let tokens: Vec<&str> = header.split_ascii_whitespace().collect();
    let n = tokens.len();
    (
        tokens[n - 2].parse().expect("width"),
        tokens[n - 1].parse().expect("height"),
    )
}

/// Every conformance main header walks, and the per-component geometry SIZ
/// yields agrees with `opj_dump` — which is what `manifest.json`'s `features`
/// block records (see its `provenance.features`).
///
/// This is the oracle for issue #56: depth, sign, and sub-sampling for all
/// `Csiz` components of 23 real codestreams, including `p0_13`'s 257 components
/// and the four sub-sampling shapes in `p0_06`. The walk covers markers the
/// decoder rejects (COC, PPM, POC, …) and `p0_02`'s reserved `0xFF30`, because
/// walking is subset-agnostic.
///
/// Skips where the corpus is absent: it is `exclude`d from the packaged
/// crate, so a `cargo test` unpacked from crates.io has no fixtures.
#[test]
fn siz_matches_opj_dump_across_the_conformance_corpus() {
    if crate::skip::excluded() {
        return;
    }
    let dir = corpus_dir();
    let text = std::fs::read_to_string(dir.join("manifest.json")).expect("read manifest");
    let manifest: serde_json::Value = serde_json::from_str(&text).expect("manifest parses");

    for entry in manifest["entries"].as_array().expect("entries") {
        let name = entry["codestream"].as_str().expect("codestream path");
        let bytes = std::fs::read(dir.join(name)).expect("read codestream");

        let (segments, _) = walk_main_header(&bytes).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert_eq!(segments[0].code, marker::SIZ, "{name}: SIZ must be first");
        let siz = decode_siz(Cursor::new(segments[0].body))
            .unwrap_or_else(|e| panic!("{name}: decode_siz: {e:?}"));

        let features = &entry["features"];
        // `features.width`/`height` are `Xsiz`/`Ysiz`, the reference grid, not
        // the image area — p1_01 declares 127x227 with a (5, 128) origin.
        assert_eq!(
            siz.x_size as u64,
            features["width"].as_u64().unwrap(),
            "{name}: Xsiz"
        );
        assert_eq!(
            siz.y_size as u64,
            features["height"].as_u64().unwrap(),
            "{name}: Ysiz"
        );
        assert_eq!(
            siz.components.len() as u64,
            features["components"].as_u64().unwrap(),
            "{name}: Csiz",
        );

        for (i, comp) in siz.components.iter().enumerate() {
            assert_eq!(
                comp.bit_depth as u64,
                features["precision"][i].as_u64().unwrap(),
                "{name}: component {i} depth",
            );
            assert_eq!(
                comp.signed,
                features["signed"][i].as_bool().unwrap(),
                "{name}: component {i} sign",
            );
            assert_eq!(
                [comp.x_sampling as u64, comp.y_sampling as u64],
                [
                    features["subsampling"][i][0].as_u64().unwrap(),
                    features["subsampling"][i][1].as_u64().unwrap(),
                ],
                "{name}: component {i} sub-sampling",
            );
        }

        // The class-1 references are one `.pgx` per graded component, decoded
        // at the entry's recorded `reduction` (OpenJPEG's `C1P0_ResFactor_list`;
        // 0 everywhere but p0_08) — so their dimensions are the oracle for
        // `component_extent_at` at that reduction, for all 23 entries. A corpus
        // refresh that changes a factor without re-recording it fails here.
        let reduction = entry["reduction"]
            .as_u64()
            .unwrap_or_else(|| panic!("{name}: manifest entry records no reduction"))
            as u8;
        for (i, reference) in entry["references"]["class1"]
            .as_array()
            .expect("class1 refs")
            .iter()
            .enumerate()
        {
            let (rw, rh) = pgx_extent(&dir.join(reference.as_str().unwrap()));
            let (cw, ch) = siz
                .component_extent_at(i, reduction)
                .expect("graded component exists");
            assert_eq!(
                (cw, ch),
                (rw, rh),
                "{name}: component {i} extent at reduction {reduction} disagrees with its \
                 reference",
            );
        }
    }
}

/// `p0_02` carries the reserved segment-less marker `0xFF30` in its main header,
/// after `COM` and before `SOT`. The walk runs to completion before any segment
/// is interpreted, so the whole header — `0xFF30` included — is traversed on the
/// way to the `Unsupported` verdict its `COD` earns.
///
/// A walker that read a length after `0xFF30` would consume the `SOT` and report
/// `Incomplete` (the input ending inside the header) instead. That is the bug this
/// codestream exists to catch, so assert the *kind* of failure: a feature
/// rejection means the walk got there, a structural one means it did not.
#[test]
fn p0_02_reserved_marker_walks_cleanly() {
    if crate::skip::excluded() {
        return;
    }
    let path = corpus_dir().join("codestreams/p0_02.j2k");
    let bytes = std::fs::read(&path).expect("read p0_02");

    let (segments, sot) = walk_main_header(&bytes).expect("main header walks");
    assert!(sot.is_ok(), "the walk reaches the SOT: {sot:?}");
    assert!(
        segments.iter().any(|s| s.code == 0xFF30),
        "p0_02 should carry the reserved 0xFF30 marker",
    );
    assert!(
        segments
            .iter()
            .find(|s| s.code == 0xFF30)
            .unwrap()
            .body
            .is_empty(),
        "0xFF30 carries no segment",
    );

    // The walk steps over `0xFF30` and the whole header parses: p0_02's COD, its
    // COC, and its `restart | pterm | segsym` style are all decoded. A naive
    // walker reports `Incomplete` here instead,
    // which is the regression this pins.
    let cs = parse(&bytes).expect("p0_02's main header is inside the decoded subset");

    // The COC overrides component 0, so the resolved parameters are its, not
    // COD's. p0_02 has one component and `opj_dump` reports `cblksty=0x34`.
    assert_eq!(cs.header.components.len(), 1);
    assert_eq!(cs.header.components[0].coding.code_block_style, 0x34);
}

// --- the reject matrix (issue #78) ----------------------------------------

/// Which typed error a caller sees, per the mapping the crate commits to:
/// `Codestream` for structural damage (truncation, lost sync, a missing
/// required marker), `Incomplete` for input that ends inside the main header,
/// `Marker` for a field encoded illegally, `Unsupported`
/// for valid JPEG 2000 that falls outside the decoded subset, and `Limit` for
/// an input past one of the decoder's resource guards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Variant {
    Codestream,
    Incomplete,
    Marker,
    Unsupported,
    Limit,
}

fn variant_of(e: &Error) -> Variant {
    match e {
        Error::Codestream(_) => Variant::Codestream,
        Error::Incomplete(_) => Variant::Incomplete,
        Error::Marker(_) => Variant::Marker,
        Error::Unsupported(_) => Variant::Unsupported,
        Error::Limit(_) => Variant::Limit,
        other => panic!("main-header parsing should not raise {other:?}"),
    }
}

/// A valid single-component header with a COD whose fields are overridden.
fn header_with_cod(cod: Vec<u8>) -> Vec<u8> {
    codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ])
}

/// Every input outside the decoded subset, mapped to the typed error a caller
/// sees. This is the contract: valid-but-not-yet-decoded is `Unsupported`, an
/// input past a resource guard is `Limit`, an illegal field is `Marker`, and
/// structural damage is `Codestream`. Nothing
/// here may be silently accepted — the alternative to a clean rejection is not
/// a slightly wrong image, it is an arbitrary one.
///
/// As each Phase 2 milestone lands, its row moves out of this table and into
/// the decoded set. A row that stops rejecting fails here first. The JP2 box
/// layer has its own matrix in `src/jp2/tests.rs`.
#[test]
fn reject_matrix_maps_every_out_of_subset_input_to_its_typed_error() {
    // (what the input carries, the error it produced, the variant it must be)
    let mut rows: Vec<(&str, Error, Variant)> = vec![
        // CAP and CPF are read now (#340), so CAP left this table; what
        // remains is the capabilities not decoded and the malformed fields.
        (
            "CAP whose length disagrees with Pcap",
            err(&header_with(&seg(marker::CAP, &[0, 2, 0, 0]))),
            Variant::Marker,
        ),
        (
            "CAP signaling a Part 2 capability",
            err(&header_with(&seg(marker::CAP, &cap_body(PART2_PCAP, &[0])))),
            Variant::Unsupported,
        ),
        (
            "CAP signaling MULTIHT",
            err(&header_with(&seg(marker::CAP, &cap15(0x2000)))),
            Variant::Unsupported,
        ),
        (
            "a second CAP",
            err(&header_with(
                &[seg(marker::CAP, &cap15(3)), seg(marker::CAP, &cap15(3))].concat(),
            )),
            Variant::Codestream,
        ),
        (
            "CPF of an odd byte count",
            err(&header_with(&seg(marker::CPF, &[0, 2, 0]))),
            Variant::Marker,
        ),
        (
            "a second CPF",
            err(&header_with(
                &[seg(marker::CPF, &[0, 2]), seg(marker::CPF, &[0, 2])].concat(),
            )),
            Variant::Codestream,
        ),
        (
            "CAP in a tile-part header",
            perr(&assemble_with_tile_markers(
                &default_header(),
                &[seg(marker::CAP, &cap15(3))],
                &[0],
            )),
            Variant::Codestream,
        ),
        (
            "CPF in a tile-part header",
            perr(&assemble_with_tile_markers(
                &default_header(),
                &[seg(marker::CPF, &[0, 2])],
                &[0],
            )),
            Variant::Codestream,
        ),
        (
            "RGN in a codestream whose CAP says it has none",
            err(&header_with(
                &[
                    seg(marker::CAP, &cap15(3)),
                    seg(marker::RGN, &rgn_body(&[0], 0, 4)),
                ]
                .concat(),
            )),
            Variant::Marker,
        ),
        (
            "tile-part RGN in a codestream whose CAP says it has none",
            perr(&assemble_with_tile_markers(
                &[default_header(), vec![seg(marker::CAP, &cap15(3))]].concat(),
                &[seg(marker::RGN, &rgn_body(&[0], 0, 4))],
                &[0],
            )),
            Variant::Marker,
        ),
        // Multiple components are decoded, so they left this table. The
        // sample limit that bounds them depends on the caller's options, so
        // it is checked after this parse (`many_components_exceed_the_sample_budget`).
        // A non-zero image origin is decoded now; one at or past the far edge
        // (XOsiz >= Xsiz, Table A-9) encloses no image and is an illegal field.
        (
            "image origin at the far edge",
            err(&codestream(&[seg(
                marker::SIZ,
                &siz_geom(512, 256, 512, 0, 512, 256, 0, 0),
            )])),
            Variant::Marker,
        ),
        // A tile grid is decoded now; one finer than `Isot` can name is not a
        // missing feature but an illegal field, since no tile-part could ever
        // name its tiles.
        (
            "tile grid past the Isot range",
            err(&codestream(&[seg(
                marker::SIZ,
                &siz_geom(65536, 1, 0, 0, 1, 1, 0, 0),
            )])),
            Variant::Marker,
        ),
        // The precinct partition is decoded, so it left this table; a zero
        // exponent above resolution 0 is still an illegal field.
        (
            "zero precinct exponent above resolution 0",
            err(&header_with_cod({
                let mut body = cod_body(0x01, 0, 1, 0, 1, 4, 4, 0, 1);
                body.extend_from_slice(&[0x55, 0x50]);
                body
            })),
            Variant::Marker,
        ),
        // The SOP/EPH delimiters are decoded, so they left this table; a
        // reserved Scod bit is still an illegal field.
        (
            "reserved Scod bit",
            err(&header_with_cod(cod_body(0x08, 0, 1, 0, 5, 4, 4, 0, 1))),
            Variant::Marker,
        ),
        // Every progression order is decoded, so they left this table; a
        // reserved code is still an illegal field.
        // Multiple quality layers are decoded, so they left this table; a
        // declared zero is still an illegal field.
        (
            "zero quality layers",
            err(&header_with_cod(cod_body(0, 0, 0, 0, 5, 4, 4, 0, 1))),
            Variant::Marker,
        ),
        // Both color transforms are decoded now (RCT and ICT), so they left
        // this table, and on fewer than three components the transform is
        // skipped. What remains out of subset is Part 2's array MCT. A
        // codestream that mixes wavelets across the three components pairs
        // a transform with the wrong wavelet, which G.2 and G.3 forbid.
        (
            "color transform over mixed wavelets",
            err(&codestream(&[
                seg(marker::SIZ, &siz_body(3, &[(7, 1, 1); 3])),
                seg(marker::COD, &cod_body(0, 0, 1, 1, 5, 4, 4, 0, 0)),
                seg(marker::COC, &coc_body(&[1], 0, 5, 4, 4, 0, 1)),
                seg(marker::QCD, &qcd_expounded(2, &[(8, 0); 16])),
            ])),
            Variant::Marker,
        ),
        // A.7.4 and A.7.5: with a PPM present, PPT is disallowed.
        (
            "PPT beside a PPM",
            perr(&assemble_with_tile_markers(
                &[
                    default_header(),
                    vec![seg(marker::PPM, &[0, 0, 0, 0, 1, 0])],
                ]
                .concat(),
                &[seg(marker::PPT, &[0, 0])],
                &[0],
            )),
            Variant::Codestream,
        ),
        (
            "Part 2 array multiple-component transform",
            err(&header_with_cod(cod_body(0, 0, 1, 2, 5, 4, 4, 0, 1))),
            Variant::Unsupported,
        ),
        (
            "reserved progression order",
            err(&header_with_cod(cod_body(0, 5, 1, 0, 5, 4, 4, 0, 1))),
            Variant::Marker,
        ),
        (
            "reserved wavelet transform",
            err(&header_with_cod(cod_body(0, 0, 1, 0, 5, 4, 4, 0, 2))),
            Variant::Marker,
        ),
        (
            "zero components",
            err(&codestream(&[seg(marker::SIZ, &siz_body(0, &[]))])),
            Variant::Marker,
        ),
        (
            "component count above the 16384 limit",
            err(&codestream(&[seg(
                marker::SIZ,
                &siz_body(markers::MAX_COMPONENTS + 1, &[]),
            )])),
            Variant::Marker,
        ),
        (
            "zero sub-sampling factor",
            err(&codestream(&[seg(marker::SIZ, &siz_body(1, &[(7, 0, 1)]))])),
            Variant::Marker,
        ),
        (
            "bit depth above 38",
            err(&codestream(&[seg(
                marker::SIZ,
                &siz_body(1, &[(38, 1, 1)]),
            )])),
            Variant::Marker,
        ),
        (
            "zero-size image",
            err(&codestream(&[seg(
                marker::SIZ,
                &siz_geom(0, 256, 0, 0, 512, 256, 0, 0),
            )])),
            Variant::Marker,
        ),
        (
            "missing SOC",
            err(&seg(marker::SIZ, &one_component())),
            Variant::Codestream,
        ),
        (
            "SIZ not the first marker",
            err(&codestream(&[seg(marker::COD, &cod_default(1))])),
            Variant::Codestream,
        ),
        (
            "unknown marker without a length, at the end of the input",
            err(&{
                let mut b = be16(marker::SOC).to_vec();
                b.extend_from_slice(&seg(marker::SIZ, &one_component()));
                b.extend_from_slice(&be16(0xFF01));
                b
            }),
            Variant::Incomplete,
        ),
        (
            "duplicate COD",
            err(&codestream(&[
                seg(marker::SIZ, &one_component()),
                seg(marker::COD, &cod_default(1)),
                seg(marker::COD, &cod_default(1)),
                seg(marker::QCD, &qcd_none(2, &[8; 16])),
            ])),
            Variant::Codestream,
        ),
    ];

    // A marker in the wrong header is a malformed codestream, in either
    // header (Table A.2): PLT, PPT and SOP in the main header, and TLM, PLM
    // and SOP in a tile-part header. EPH stands alone in either.
    let in_tile = |marker: Vec<u8>| {
        perr(&assemble_with_tile_markers(
            &default_header(),
            &[marker],
            &[0],
        ))
    };
    for (name, code) in [
        ("PLT in the main header", marker::PLT),
        ("PPT in the main header", marker::PPT),
        ("SOP in the main header", marker::SOP),
    ] {
        rows.push((
            name,
            err(&header_with(&seg(code, &[0, 0]))),
            Variant::Codestream,
        ));
    }
    rows.push((
        "EPH in the main header",
        err(&header_with(&be16(marker::EPH))),
        Variant::Codestream,
    ));
    for (name, code) in [
        ("TLM in a tile-part header", marker::TLM),
        ("PLM in a tile-part header", marker::PLM),
        ("SOP in a tile-part header", marker::SOP),
    ] {
        rows.push((name, in_tile(seg(code, &[0, 0])), Variant::Codestream));
    }
    rows.push((
        "EPH in a tile-part header",
        in_tile(be16(marker::EPH).to_vec()),
        Variant::Codestream,
    ));
    // The main-header-only SIZ, PPM and CRG, and the delimiters, in a
    // tile-part header. A delimiter would be `Codestream` by another arm
    // too (it breaks the chain to `SOD`), so each must be refused by name.
    for (name, marker) in [
        (
            "SIZ in a tile-part header",
            seg(marker::SIZ, &one_component()),
        ),
        (
            "PPM in a tile-part header",
            seg(marker::PPM, &[0, 0, 0, 0, 1, 0]),
        ),
        ("CRG in a tile-part header", seg(marker::CRG, &[0, 0, 0, 0])),
        ("SOT in a tile-part header", synth::sot(0, 0, 0, 1)),
        ("SOC in a tile-part header", be16(marker::SOC).to_vec()),
        ("EOC in a tile-part header", be16(marker::EOC).to_vec()),
    ] {
        let error = in_tile(marker);
        assert!(
            error
                .to_string()
                .contains("is not permitted in a tile-part header"),
            "{name}: got {error:?}"
        );
        rows.push((name, error, Variant::Codestream));
    }

    // Every JPEG 2000 Part 2 codestream marker (0xFF70..=0xFF79): out of the
    // Part 1 subset, so each is an `Unsupported` feature the moment it appears,
    // in either header, never half-parsed as Part 1 (issue #78).
    for (name, code) in [
        ("DCO", marker::DCO),
        ("VMS", marker::VMS),
        ("DFS", marker::DFS),
        ("ADS", marker::ADS),
        ("ATK", marker::ATK),
        ("MCT", marker::MCT),
        ("MCC", marker::MCC),
        ("NLT", marker::NLT),
        ("MCO", marker::MCO),
        ("CBD", marker::CBD),
    ] {
        rows.push((
            name,
            err(&header_with(&seg(code, &[0, 0]))),
            Variant::Unsupported,
        ));
        rows.push((name, in_tile(seg(code, &[0, 0])), Variant::Unsupported));
    }

    // A marker no part of the standard this decoder reads defines: valid
    // syntax, not decoded, in either header.
    rows.push((
        "unrecognized marker in the main header",
        err(&header_with(&seg(0xFF7F, &[0, 0]))),
        Variant::Unsupported,
    ));
    rows.push((
        "unrecognized marker in a tile-part header",
        in_tile(seg(0xFF7F, &[0, 0])),
        Variant::Unsupported,
    ));
    // A reserved segment-less marker: A.1.3 has a decoder skip it, and the
    // main header does. OpenJPEG 2.5.0 refuses one in a tile-part header,
    // and so does this decoder, as a marker it does not read.
    rows.push((
        "reserved segment-less marker in a tile-part header",
        in_tile(be16(0xFF30).to_vec()),
        Variant::Unsupported,
    ));
    // An unrecognized marker whose chain to `SOD` steps over a segment-less
    // code on the way: still a whole header, so `Unsupported`.
    rows.push((
        "unrecognized marker, then a reserved one, then SOD",
        in_tile([seg(0xFF7F, &[]), be16(0xFF30).to_vec()].concat()),
        Variant::Unsupported,
    ));

    // Every code-block style flag that is not yet decoded, individually. Each
    // changes how Tier-1 reads a code-block, so none may be ignored. `bypass`,
    // `restart`, `predictable termination`, `segmentation symbols`, `vertically
    // causal context`, `reset context probabilities` and the HT bit have left
    // this table, leaving only the HTJ2K mixed-mode bit without the HT bit,
    // which `check_block_coder` refuses as a reserved value (`Marker`).
    use markers::code_block_style::{HT, LAZY, PTERM, RESET, SEGSYM, TERMALL, VCAUSAL};
    for (bit, name) in markers::code_block_style::FLAGS {
        if bit & (LAZY | TERMALL | PTERM | SEGSYM | VCAUSAL | RESET | HT) != 0 {
            continue;
        }
        rows.push((
            name,
            err(&header_with_cod(cod_body(0, 0, 1, 0, 5, 4, 4, bit, 1))),
            Variant::Marker,
        ));
    }
    // MIXED is decoded, but ISO/IEC 15444-15 A.4 allows its Part 1 blocks
    // neither bypass nor termination on each pass, and a `CAP` that says each
    // tile-component holds one kind of block (HTDECLARED) rules it out.
    for (name, bit) in [("MIXED with bypass", LAZY), ("MIXED with termall", TERMALL)] {
        rows.push((
            name,
            err(&header_with_cod(cod_body(
                0,
                0,
                1,
                0,
                5,
                4,
                4,
                0xC0 | bit,
                1,
            ))),
            Variant::Marker,
        ));
    }
    rows.push((
        "MIXED under an HTDECLARED CAP",
        err(&codestream(&[
            seg(marker::SIZ, &one_component()),
            seg(marker::CAP, &cap15(0x8000)),
            seg(marker::COD, &cod_body(0, 0, 1, 0, 5, 4, 4, 0xC0, 1)),
            seg(marker::QCD, &qcd_none(2, &[8; 16])),
        ])),
        Variant::Marker,
    ));

    let wrong: Vec<String> = rows
        .iter()
        .filter(|(_, error, want)| variant_of(error) != *want)
        .map(|(feature, error, want)| format!("  {feature}: expected {want:?}, got {error:?}"))
        .collect();
    assert!(
        wrong.is_empty(),
        "{} inputs mapped to the wrong error variant:\n{}",
        wrong.len(),
        wrong.join("\n"),
    );
}

/// The decoded style bits — bypass, restart, predictable termination,
/// segmentation symbols, vertically causal context, and reset context
/// probabilities — parse, and so do the HT bit and MIXED; only the
/// mixed-mode bit without the HT bit does not, and a style byte mixing it
/// with decoded flags still rejects, naming only the reserved bit.
#[test]
fn the_decoded_styles_parse_and_the_rest_still_reject() {
    use markers::code_block_style::{HT, LAZY, PTERM, RESET, SEGSYM, TERMALL, VCAUSAL};

    // Every combination of the decoded flags parses.
    for style in [
        0,
        LAZY,
        TERMALL,
        PTERM,
        SEGSYM,
        VCAUSAL,
        RESET,
        LAZY | TERMALL | PTERM | SEGSYM | VCAUSAL | RESET,
        HT,
        HT | VCAUSAL,
        0xC0,
        0xC0 | PTERM | SEGSYM | VCAUSAL | RESET,
    ] {
        let bytes = codestream(&[
            seg(marker::SIZ, &one_component()),
            seg(marker::COD, &cod_body(0, 0, 1, 0, 5, 4, 4, style, 1)),
            seg(marker::QCD, &qcd_none(2, &[8; 16])),
        ]);
        let (header, _, _) = parse_main_header(&bytes).expect("a decoded style parses");
        assert_eq!(header.cod.coding.code_block_style, style);
    }

    // Decoded flags beside the reserved bit: the message names only the
    // reserved bit, so it says what is actually wrong.
    let e = err(&header_with_cod(cod_body(
        0,
        0,
        1,
        0,
        5,
        4,
        4,
        VCAUSAL | RESET | 0x80, // + the mixed-mode bit, without the HT bit
        1,
    )));
    let Error::Marker(message) = &e else {
        panic!("got {e:?}")
    };
    assert_eq!(
        message.message(),
        "`COD` sets reserved code-block style bit 0x80 without 0x40"
    );
    for decoded in [
        "high-throughput",
        "selective arithmetic coding bypass",
        "vertically causal context",
        "reset context probabilities",
        "termination on each coding pass",
        "segmentation symbols",
        "predictable termination",
    ] {
        assert!(
            !message.message().contains(decoded),
            "{decoded} is decoded and must not be named as a blocker: {message}"
        );
    }
}

/// A code-block style names the flags it carries, so a rejection tells the
/// caller which feature to look up rather than printing a bare bit pattern.
#[test]
fn code_block_style_rejection_names_the_flags() {
    // The HTJ2K mixed-mode bit has a meaning only beside the HT bit
    // (ISO/IEC 15444-15 A.4). Without it the bit is reserved: a malformed
    // field, named by its value, whatever else the style byte holds.
    for style in [0x80u8, 0x88] {
        let e = err(&header_with_cod(cod_body(0, 0, 1, 0, 5, 4, 4, style, 1)));
        let Error::Marker(message) = &e else {
            panic!("{style:#04X}: got {e:?}")
        };
        assert_eq!(
            message.message(),
            "`COD` sets reserved code-block style bit 0x80 without 0x40",
            "{style:#04X}"
        );
    }

    // Every bit of the style byte is allocated, so nothing goes unnamed.
    let all: u8 = markers::code_block_style::FLAGS
        .iter()
        .fold(0, |acc, (bit, _)| acc | bit);
    assert_eq!(all, u8::MAX, "every style bit must be named");
}

// --- COC / QCC per-component overrides (issue #58) -------------------------

/// `SPcoc` body: the tail COD and COC share, minus the component index and
/// `Scoc`.
fn coc_body(
    index_bytes: &[u8],
    scoc: u8,
    nl: u8,
    xcb: u8,
    ycb: u8,
    style: u8,
    transform: u8,
) -> Vec<u8> {
    let mut b = index_bytes.to_vec();
    b.push(scoc);
    b.extend_from_slice(&[nl, xcb, ycb, style, transform]);
    b
}

fn parsed(segments: &[Vec<u8>]) -> crate::codestream::MainHeader {
    let (header, _, _) = parse_main_header(&codestream(segments)).expect("parses");
    header
}

/// The whole of A.6.2 and A.6.5: a component with no COC takes COD's coding
/// parameters, one with a COC takes the COC's, and the same for QCC over QCD.
#[test]
fn overrides_resolve_else_default_per_component() {
    let siz = siz_body(3, &[(15, 1, 1); 3]);
    let header = parsed(&[
        seg(marker::SIZ, &siz),
        seg(marker::COD, &cod_body(0, 0, 1, 0, 5, 4, 4, 0, 1)),
        // Component 1 alone overrides the coding style: 3 levels, restart.
        seg(marker::COC, &coc_body(&[1], 0, 3, 2, 2, 0x04, 1)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
        // Component 2 alone overrides the quantization: 4 guard bits. Its
        // levels stay COD's 5, so the table needs the full 16 entries.
        seg(marker::QCC, &{
            let mut b = vec![2u8];
            b.extend_from_slice(&qcd_none(4, &[9; 16]));
            b
        }),
    ]);

    // Component 0: both defaults.
    assert_eq!(header.components[0].coding, header.cod.coding);
    assert_eq!(header.components[0].quant, header.qcd);

    // Component 1: COC's coding, QCD's quantization.
    assert_eq!(header.components[1].coding.decomposition_levels, 3);
    assert_eq!(header.components[1].coding.code_block_style, 0x04);
    assert_eq!(header.components[1].coding.code_block_width, 2);
    assert_eq!(header.components[1].quant, header.qcd);

    // Component 2: COD's coding, QCC's quantization.
    assert_eq!(header.components[2].coding, header.cod.coding);
    assert_eq!(header.components[2].quant.guard_bits, 4);
    assert_ne!(header.components[2].quant, header.qcd);
}

/// `Ccoc`/`Cqcc` is one byte while `Csiz < 257` and two bytes at 257 and above
/// (A.6.2). Read at the wrong width, every field after it shifts by a byte and
/// the segment either overruns or decodes garbage. `p0_13` has 257 components,
/// so this boundary is live in the corpus.
#[test]
fn component_index_is_two_bytes_from_257_components() {
    // 256 components: one-byte index.
    let narrow = vec![(15u8, 1u8, 1u8); 256];
    let header = parsed(&[
        seg(marker::SIZ, &siz_body(256, &narrow)),
        seg(marker::COD, &cod_body(0, 0, 1, 0, 5, 4, 4, 0, 1)),
        seg(marker::COC, &coc_body(&[255], 0, 3, 4, 4, 0, 1)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]);
    assert_eq!(header.components[255].coding.decomposition_levels, 3);
    assert_eq!(header.components[0].coding.decomposition_levels, 5);

    // 257 components: two-byte index. The same one-byte body must now fail.
    let wide = vec![(15u8, 1u8, 1u8); 257];
    let header = parsed(&[
        seg(marker::SIZ, &siz_body(257, &wide)),
        seg(marker::COD, &cod_body(0, 0, 1, 0, 5, 4, 4, 0, 1)),
        seg(marker::COC, &coc_body(&[0x01, 0x00], 0, 3, 4, 4, 0, 1)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]);
    assert_eq!(header.components[256].coding.decomposition_levels, 3);
    assert_eq!(header.components[0].coding.decomposition_levels, 5);
}

#[test]
fn an_override_past_the_component_count_is_a_marker_error() {
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_default(1)),
        seg(marker::COC, &coc_body(&[3], 0, 3, 4, 4, 0, 1)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]);
    assert!(matches!(err(&bytes), Error::Marker(_)));
}

/// A.6.2 and A.6.5 allow one COC and one QCC per component per header. A second
/// is malformed, not a later-wins override — guessing would decode an image the
/// encoder never described.
#[test]
fn a_second_override_for_one_component_is_a_codestream_error() {
    let coc = seg(marker::COC, &coc_body(&[0], 0, 3, 4, 4, 0, 1));
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_default(1)),
        coc.clone(),
        coc,
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]);
    assert!(matches!(err(&bytes), Error::Codestream(_)));

    let qcc = seg(marker::QCC, &{
        let mut b = vec![0u8];
        b.extend_from_slice(&qcd_none(2, &[8; 16]));
        b
    });
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_default(1)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
        qcc.clone(),
        qcc,
    ]);
    assert!(matches!(err(&bytes), Error::Codestream(_)));
}

/// `Scoc` bit 0 signals an explicit precinct partition for one component, which
/// overrides COD's for that component alone; its other seven bits are reserved
/// and must be zero.
#[test]
fn a_coc_carries_its_own_precinct_partition() {
    let with = |scoc, tail: &[u8]| {
        let mut coc = coc_body(&[0], scoc, 3, 4, 4, 0, 1);
        coc.extend_from_slice(tail);
        let header = vec![
            seg(marker::SIZ, &one_component()),
            seg(marker::COD, &cod_default(1)),
            seg(marker::COC, &coc),
            seg(marker::QCD, &qcd_none(2, &[8; 16])),
        ];
        let data = [0xDE, 0xAD];
        assemble(&header, &synth::sot(0, psot_for(&data), 0, 1), &data, true)
    };
    // Four resolutions (NL = 3), so four precinct bytes.
    let bytes = with(0x01, &[0x22, 0x33, 0x44, 0x55]);
    let cs = parse(&bytes).expect("COC precincts parse");
    assert_eq!(
        cs.header.components[0].coding.precinct_sizes,
        vec![(2, 2), (3, 3), (4, 4), (5, 5)],
    );
    // COD's own partition stays maximal — the COC replaced it for the component,
    // not for the codestream.
    assert!(cs.header.cod.coding.precinct_sizes.is_empty());

    assert!(matches!(perr(&with(0x02, &[])), Error::Marker(_)));
    assert!(matches!(perr(&with(0x80, &[])), Error::Marker(_)));
}

/// A COC's style byte goes through the same gate COD's does: a reserved bit
/// on any component is still refused, and the message names the `COC`.
#[test]
fn a_coc_cannot_smuggle_in_an_undecoded_code_block_style() {
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_default(1)),
        seg(marker::COC, &coc_body(&[0], 0, 3, 4, 4, 0x80, 1)), // mixed-mode bit alone (reserved)
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]);
    let e = err(&bytes);
    let Error::Marker(message) = &e else {
        panic!("got {e:?}")
    };
    assert_eq!(
        message.message(),
        "`COC` sets reserved code-block style bit 0x80 without 0x40"
    );
}

/// Which color transform applies follows from the wavelet, and COC makes the
/// wavelet per component. RCT is defined over three integer components, so a COC
/// that moves one of the first three to 9/7 describes a transform that does not
/// exist: G.2 allows RCT only with the 5/3, so the field is illegal.
#[test]
fn a_coc_moving_a_color_component_to_the_97_wavelet_is_marker() {
    // Each 9/7 component gets a scalar QCC so the wavelet/quant pairing is
    // sound and the failure under test is the color transform alone.
    let scalar_qcc = |component: u8| {
        seg(marker::QCC, &{
            let mut b = vec![component];
            b.extend_from_slice(&qcd_expounded(2, &[(8, 0); 16]));
            b
        })
    };

    let siz = siz_body(3, &[(15, 1, 1); 3]);
    let bytes = codestream(&[
        seg(marker::SIZ, &siz),
        // mct = 1, reversible 5/3: a valid RCT codestream.
        seg(marker::COD, &cod_body(0, 0, 1, 1, 5, 4, 4, 0, 1)),
        // ... except component 1 is 9/7.
        seg(marker::COC, &coc_body(&[1], 0, 5, 4, 4, 0, 0)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
        scalar_qcc(1),
    ]);
    let e = err(&bytes);
    let Error::Marker(message) = &e else {
        panic!("got {e:?}")
    };
    assert!(message.message().contains("component 1"), "{message}");

    // A fourth component on 9/7 is outside the transform, so it is allowed.
    let siz = siz_body(4, &[(15, 1, 1); 4]);
    let bytes = codestream(&[
        seg(marker::SIZ, &siz),
        seg(marker::COD, &cod_body(0, 0, 1, 1, 5, 4, 4, 0, 1)),
        seg(marker::COC, &coc_body(&[3], 0, 5, 4, 4, 0, 0)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
        scalar_qcc(3),
    ]);
    assert!(parse_main_header(&bytes).is_ok());
}

/// A malformed QCC must report as a QCC fault, not as a fault in QCD. The two
/// share a body parser, and a per-component override that blames the
/// codestream-wide default sends a reader to the wrong marker.
#[test]
fn a_malformed_qcc_names_qcc_and_not_qcd() {
    // Scalar expounded (style 2) with an odd-length step table: truncated.
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_default(1)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
        seg(marker::QCC, &[0, (2 << 5) | 2, 0x00]),
    ]);
    let e = err(&bytes);
    let Error::Marker(message) = &e else {
        panic!("got {e:?}")
    };
    assert!(message.message().contains("QCC"), "{message}");
    assert!(!message.message().contains("QCD"), "{message}");
}

// --- RGN: region of interest, maxshift (issue #77) --------------------------

fn rgn_body(index_bytes: &[u8], srgn: u8, shift: u8) -> Vec<u8> {
    let mut b = index_bytes.to_vec();
    b.extend_from_slice(&[srgn, shift]);
    b
}

/// An RGN names one component and lifts its region above the background by
/// `SPrgn` bit-planes. Components it does not name keep a shift of zero.
#[test]
fn rgn_sets_the_maxshift_of_one_component() {
    let header = parsed(&[
        seg(marker::SIZ, &siz_body(3, &[(15, 1, 1); 3])),
        seg(marker::COD, &cod_default(1)),
        seg(marker::RGN, &rgn_body(&[1], 0, 9)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]);
    assert_eq!(header.components[0].roi_shift, 0);
    assert_eq!(header.components[1].roi_shift, 9);
    assert_eq!(header.components[2].roi_shift, 0);
}

/// `Crgn` has the same width rule as `Ccoc` and `Cqcc`: one byte below 257
/// components, two from 257 up.
#[test]
fn rgn_component_index_is_two_bytes_from_257_components() {
    let header = parsed(&[
        seg(marker::SIZ, &siz_body(257, &vec![(15u8, 1u8, 1u8); 257])),
        seg(marker::COD, &cod_default(1)),
        seg(marker::RGN, &rgn_body(&[0x01, 0x00], 0, 4)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]);
    assert_eq!(header.components[256].roi_shift, 4);
    assert_eq!(header.components[0].roi_shift, 0);
}

/// `Srgn = 0` (implicit — the maxshift of Annex H) is the only style Part 1
/// defines. OpenJPEG reads the byte and never looks at it, so a Part 2 style
/// decodes there as though it were maxshift; reject it instead.
#[test]
fn a_non_maxshift_roi_style_is_unsupported() {
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_default(1)),
        seg(marker::RGN, &rgn_body(&[0], 1, 9)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]);
    assert!(matches!(err(&bytes), Error::Unsupported(_)));
}

#[test]
fn an_rgn_past_the_component_count_is_a_marker_error() {
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_default(1)),
        seg(marker::RGN, &rgn_body(&[3], 0, 9)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]);
    assert!(matches!(err(&bytes), Error::Marker(_)));
}

#[test]
fn a_second_rgn_for_one_component_is_a_codestream_error() {
    let rgn = seg(marker::RGN, &rgn_body(&[0], 0, 9));
    let bytes = codestream(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_default(1)),
        rgn.clone(),
        rgn,
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]);
    assert!(matches!(err(&bytes), Error::Codestream(_)));
}

/// A short or long RGN segment is malformed: `Lrgn` is exactly `2 + Crgn`.
#[test]
fn a_wrong_length_rgn_is_rejected() {
    for body in [vec![0u8, 0], vec![0u8, 0, 9, 9]] {
        let bytes = codestream(&[
            seg(marker::SIZ, &one_component()),
            seg(marker::COD, &cod_default(1)),
            seg(marker::RGN, &body),
            seg(marker::QCD, &qcd_none(2, &[8; 16])),
        ]);
        assert!(
            matches!(err(&bytes), Error::Marker(_)),
            "{body:?} should reject"
        );
    }
}

/// SOC + `header` + a tile-part whose header carries `markers` before SOD.
///
/// The markers ride in the `sot` slot of [`assemble`], which splices its
/// argument verbatim between the main header and SOD — one byte layout for
/// every tile-part test. `Psot` counts them as part of the tile-part header.
fn assemble_with_tile_markers(header: &[Vec<u8>], markers: &[Vec<u8>], data: &[u8]) -> Vec<u8> {
    let markers_len: usize = markers.iter().map(Vec::len).sum();
    let mut sot = synth::sot(0, psot_for(data) + markers_len as u32, 0, 1);
    for m in markers {
        sot.extend_from_slice(m);
    }
    assemble(header, &sot, data, true)
}

/// A tile-part RGN *replaces* the main header's for that tile (A.6.3), so
/// honoring only the main-header one would decode a different image rather
/// than a slightly worse one. `p0_06` is exactly this codestream: maxshift 11
/// in the main header, 9 in the tile-part header — 9 is what the tile was
/// coded with.
///
/// The override belongs to the *tile*, so it lands on the tile's header and the
/// main header keeps its own value. Another tile of the same image, carrying no
/// RGN, would still take 11.
#[test]
fn a_tile_part_rgn_overrides_the_main_header_shift() {
    let mut header = default_header();
    header.push(seg(marker::RGN, &rgn_body(&[0], 0, 11)));
    let rgn = seg(marker::RGN, &rgn_body(&[0], 0, 9));
    let bytes = assemble_with_tile_markers(&header, &[rgn], &[1, 2]);

    let cs = parse(&bytes).expect("parse");
    assert_eq!(cs.tile_header(0).unwrap().components[0].roi_shift, 9);
    assert_eq!(
        cs.header.components[0].roi_shift, 11,
        "the tile's override must not be written back over the main header"
    );
}

/// A tile-part RGN with no main-header counterpart sets the shift from zero,
/// and it applies only to the component it names.
#[test]
fn a_tile_part_rgn_names_one_component() {
    let header = [
        seg(marker::SIZ, &siz_body(3, &[(15, 1, 1); 3])),
        seg(marker::COD, &cod_default(1)),
        seg(marker::RGN, &rgn_body(&[2], 0, 11)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ];
    let rgn = seg(marker::RGN, &rgn_body(&[1], 0, 9));
    let bytes = assemble_with_tile_markers(&header, &[rgn], &[1, 2]);

    let cs = parse(&bytes).expect("parse");
    let tile = cs.tile_header(0).expect("resolve tile 0");
    assert_eq!(tile.components[0].roi_shift, 0);
    assert_eq!(tile.components[1].roi_shift, 9, "the tile-part's RGN");
    assert_eq!(
        tile.components[2].roi_shift, 11,
        "the main header's, unopposed"
    );
}

/// A tile-part POC **overrides** the main header's (A.6.6: "Tile-part POC >
/// Main POC"): the tile walks its own volumes only. OpenJPEG appends the
/// tile's volumes after the main header's instead (docs/openjpeg-departures.md). The
/// main header keeps its own volume for any tile without a POC.
#[test]
fn a_tile_part_poc_overrides_the_main_header_poc() {
    // Main POC: resolutions [0, 2), LRCP. Tile POC: resolutions [0, 3), RLCP.
    let main_poc = [0u8, 0, 0, 1, 2, 1, 0];
    let header = [
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_default(1)),
        seg(marker::POC, &main_poc),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ];
    let tile_poc = seg(marker::POC, &[0u8, 0, 0, 1, 3, 1, 1]);
    let bytes = assemble_with_tile_markers(&header, &[tile_poc], &[1, 2]);

    let cs = parse(&bytes).expect("parse");
    let tile = cs.tile_header(0).expect("resolve tile 0");
    assert_eq!(tile.poc.len(), 1, "the tile's volume alone");
    assert_eq!(
        (tile.poc[0].res_end, tile.poc[0].progression),
        (3, markers::Progression::Rlcp),
        "the tile-part's volume, not the main header's",
    );
    assert_eq!(cs.header.poc.len(), 1);
    assert_eq!(cs.header.poc[0].progression, markers::Progression::Lrcp);
}

/// Two tile-parts of tile 0: the first with no markers, the second with
/// `second_markers` in its header.
fn with_later_tile_part_markers(header: &[Vec<u8>], second_markers: &[Vec<u8>]) -> Vec<u8> {
    let mut bytes = be16(marker::SOC).to_vec();
    for part in header {
        bytes.extend_from_slice(part);
    }
    bytes.extend_from_slice(&synth::sot(0, psot_for(&[1]), 0, 2));
    bytes.extend_from_slice(&be16(marker::SOD));
    bytes.push(1);
    let markers: usize = second_markers.iter().map(Vec::len).sum();
    bytes.extend_from_slice(&synth::sot(0, psot_for(&[2]) + markers as u32, 1, 2));
    for m in second_markers {
        bytes.extend_from_slice(m);
    }
    bytes.extend_from_slice(&be16(marker::SOD));
    bytes.push(2);
    bytes.extend_from_slice(&be16(marker::EOC));
    bytes
}

/// A.6.6 puts a tile's POC in its first tile-part. When the first POC is in a
/// later one, the first packets can only have followed the main header's
/// order, so the tile walks the main volumes and then its own, as OpenJPEG
/// does, and the 32-volume budget counts both.
#[test]
fn a_poc_first_seen_in_a_later_tile_part_appends_to_the_main_header_poc() {
    let header = |main_volumes: usize| {
        vec![
            seg(marker::SIZ, &one_component()),
            seg(marker::COD, &cod_default(1)),
            seg(marker::POC, &poc_volumes(main_volumes)),
            seg(marker::QCD, &qcd_none(2, &[8; 16])),
        ]
    };
    let tile_poc = seg(marker::POC, &[0u8, 0, 0, 1, 3, 1, 1]);
    let bytes = with_later_tile_part_markers(&header(1), std::slice::from_ref(&tile_poc));
    let cs = parse(&bytes).expect("parse");
    let tile = cs.tile_header(0).expect("resolve tile 0");
    assert_eq!(tile.poc.len(), 2, "main volume then tile volume");
    assert_eq!(tile.poc[0], cs.header.poc[0]);
    assert_eq!(
        (tile.poc[1].res_end, tile.poc[1].progression),
        (3, markers::Progression::Rlcp),
    );

    let bytes = with_later_tile_part_markers(&header(32), &[tile_poc]);
    let error = parse(&bytes).expect_err("33 walked volumes should reject");
    assert!(crate::error::is_fixed_limit(
        &error,
        crate::LimitKind::PocVolumes
    ));
}

/// A tile with no POC of its own keeps the main header's volumes.
#[test]
fn a_tile_without_a_poc_keeps_the_main_header_poc() {
    let main_poc = [0u8, 0, 0, 1, 2, 1, 0];
    let header = [
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_default(1)),
        seg(marker::POC, &main_poc),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ];
    // A tile COD makes the tile resolve to its own header rather than borrow
    // the main header's.
    let tile_cod = seg(marker::COD, &cod_default(1));
    let bytes = assemble_with_tile_markers(&header, &[tile_cod], &[1, 2]);

    let cs = parse(&bytes).expect("parse");
    let tile = cs.tile_header(0).expect("resolve tile 0");
    assert_eq!(tile.poc, cs.header.poc);
    assert_eq!(tile.poc.len(), 1);
}

/// **A tile COD outranks a main-header COC.** This is the whole reason the main
/// header keeps its raw overrides rather than only its resolved components.
///
/// A.6.1's precedence for a component is `tile COC > tile COD > main COC > main
/// COD`. Component 0 here has a main-header COC (3 levels) and the tile carries a
/// COD (2 levels). Resolving the tile by laying its markers over the main
/// header's *resolved* components would leave the main COC's 3 levels on top —
/// the value that lost — and every subband bound, packet count and code-block in
/// the tile would be computed for a pyramid the encoder never used.
///
/// Component 1, with no COC anywhere, takes the tile COD too; a component whose
/// COC is in the *tile* header would outrank it, which the next test covers.
#[test]
fn a_tile_cod_outranks_a_main_header_coc() {
    let header = [
        seg(marker::SIZ, &siz_body(2, &[(15, 1, 1); 2])),
        // Main COD: 5 levels for everything.
        seg(marker::COD, &cod_body(0, 0, 1, 0, 5, 4, 4, 0, 1)),
        // Main COC: component 0 alone drops to 3 levels.
        seg(marker::COC, &coc_body(&[0], 0, 3, 4, 4, 0, 1)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ];
    // Tile COD: 2 levels, for every component of this tile.
    let tile_cod = seg(marker::COD, &cod_body(0, 0, 1, 0, 2, 4, 4, 0, 1));
    let bytes = assemble_with_tile_markers(&header, &[tile_cod], &[1, 2]);

    let cs = parse(&bytes).expect("parse");
    let tile = cs.tile_header(0).expect("resolve tile 0");
    assert_eq!(
        tile.components[0].coding.decomposition_levels, 2,
        "the tile COD must beat the main-header COC, not lose to it"
    );
    assert_eq!(tile.components[1].coding.decomposition_levels, 2);

    // The main header keeps its own resolution: another tile carrying no COD
    // would still see the COC's 3 levels.
    assert_eq!(cs.header.components[0].coding.decomposition_levels, 3);
    assert_eq!(cs.header.components[1].coding.decomposition_levels, 5);
}

/// The rest of A.6.1's ladder: a tile COC beats the tile COD, and a component
/// named by neither tile marker falls back through the main COC to the main COD.
/// The same order governs QCC over QCD.
#[test]
fn tile_overrides_resolve_in_the_standard_s_precedence_order() {
    let header = [
        seg(marker::SIZ, &siz_body(3, &[(15, 1, 1); 3])),
        seg(marker::COD, &cod_body(0, 0, 1, 0, 5, 4, 4, 0, 1)),
        // Component 2's only override lives in the main header.
        seg(marker::COC, &coc_body(&[2], 0, 4, 4, 4, 0, 1)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ];
    let tile_markers = [
        // Tile COD: 2 levels, the tile's new default.
        seg(marker::COD, &cod_body(0, 0, 1, 0, 2, 4, 4, 0, 1)),
        // Tile COC: component 0 alone goes to 1 level, outranking the tile COD.
        seg(marker::COC, &coc_body(&[0], 0, 1, 4, 4, 0, 1)),
        // Tile QCD: 5 guard bits for the tile.
        seg(marker::QCD, &qcd_none(5, &[8; 16])),
        // Tile QCC: component 1 alone goes to 6, outranking the tile QCD.
        seg(marker::QCC, &{
            let mut b = vec![1u8];
            b.extend_from_slice(&qcd_none(6, &[8; 16]));
            b
        }),
    ];
    let bytes = assemble_with_tile_markers(&header, &tile_markers, &[1, 2]);

    let cs = parse(&bytes).expect("parse");
    let tile = cs.tile_header(0).expect("resolve tile 0");
    let levels = |c: usize| tile.components[c].coding.decomposition_levels;
    assert_eq!(levels(0), 1, "tile COC beats tile COD");
    assert_eq!(levels(1), 2, "tile COD, with no COC anywhere");
    assert_eq!(levels(2), 2, "tile COD beats the main COC's 4");

    let guard = |c: usize| tile.components[c].quant.guard_bits;
    assert_eq!(guard(0), 5, "tile QCD");
    assert_eq!(guard(1), 6, "tile QCC beats tile QCD");
    assert_eq!(guard(2), 5, "tile QCD");
}

/// A component named by no tile marker at all still resolves through the main
/// header's own ladder, unchanged.
#[test]
fn a_tile_with_no_overrides_takes_the_main_header_s_resolution() {
    let header = [
        seg(marker::SIZ, &siz_body(2, &[(15, 1, 1); 2])),
        seg(marker::COD, &cod_body(0, 0, 1, 0, 5, 4, 4, 0, 1)),
        seg(marker::COC, &coc_body(&[0], 0, 3, 4, 4, 0, 1)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ];
    let bytes = assemble(&header, &synth::sot(0, 0, 0, 1), &[1, 2], true);

    let cs = parse(&bytes).expect("parse");
    assert_eq!(cs.tile_header(0).unwrap().components, cs.header.components);
}

/// The coding-parameter overrides belong to the *first* tile-part of a tile
/// (A.4.2): they say how the tile's packets are read, and a later part cannot
/// restate what the earlier parts were already decoded under. A conformant
/// encoder never emits one, so a codestream that does is malformed.
#[test]
fn a_coding_override_in_a_later_tile_part_is_codestream() {
    let first_data = [7, 7, 7];
    let tile_cod = seg(marker::COD, &cod_body(0, 0, 1, 0, 2, 4, 4, 0, 1));

    let mut bytes = be16(marker::SOC).to_vec();
    for part in default_header() {
        bytes.extend_from_slice(&part);
    }
    bytes.extend_from_slice(&synth::sot(0, psot_for(&first_data), 0, 2));
    bytes.extend_from_slice(&be16(marker::SOD));
    bytes.extend_from_slice(&first_data);
    // The second tile-part carries a COD, which only the first one may.
    bytes.extend_from_slice(&synth::sot(0, 0, 1, 2));
    bytes.extend_from_slice(&tile_cod);
    bytes.extend_from_slice(&be16(marker::SOD));
    bytes.extend_from_slice(&[8, 8]);
    bytes.extend_from_slice(&be16(marker::EOC));

    assert!(matches!(perr(&bytes), Error::Codestream(_)));
}

/// A tile COD/QCD pair must hold every invariant the main header's does: the
/// quantization table has to cover the levels the coding style declares. A tile
/// COD that deepens the pyramid past what the main QCD's table describes is a
/// malformed marker, caught when the tile resolves rather than at decode time.
#[test]
fn a_tile_cod_outrunning_the_quantization_table_is_marker() {
    let header = [
        seg(marker::SIZ, &one_component()),
        seg(marker::COD, &cod_body(0, 0, 1, 0, 2, 4, 4, 0, 1)),
        // Seven entries: enough for 2 levels (3*2 + 1), not for 5.
        seg(marker::QCD, &qcd_none(2, &[8; 7])),
    ];
    let tile_cod = seg(marker::COD, &cod_body(0, 0, 1, 0, 5, 4, 4, 0, 1));
    let bytes = assemble_with_tile_markers(&header, &[tile_cod], &[1, 2]);
    assert!(matches!(perr(&bytes), Error::Marker(_)));
}

/// A.6.3 allows one RGN per component per header. Two in the same tile-part
/// header for one component is a malformed codestream, exactly as it is in the
/// main header; guessing which wins would decode an image the encoder never
/// described.
#[test]
fn a_second_tile_part_rgn_for_one_component_is_a_codestream_error() {
    let rgn = seg(marker::RGN, &rgn_body(&[0], 0, 9));
    let bytes = assemble_with_tile_markers(&default_header(), &[rgn.clone(), rgn], &[1, 2]);
    assert!(matches!(perr(&bytes), Error::Codestream(_)));
}

/// The tile-part form goes through the same `decode_rgn` as the main header's,
/// so a non-maxshift style rejects as unsupported there too.
#[test]
fn a_tile_part_rgn_with_a_part_2_style_is_unsupported() {
    let rgn = seg(marker::RGN, &rgn_body(&[0], 1, 9));
    let bytes = assemble_with_tile_markers(&default_header(), &[rgn], &[1, 2]);
    assert!(matches!(perr(&bytes), Error::Unsupported(_)));
}

// --- TLM / PLM / PLT: length markers (issue #72) -----------------------------

use super::markers::TlmEntry;

/// The TLM entries of a codestream's main header, in marker order. The parse
/// checks each one and drops it, so this reads them again from the header.
fn tlm_entries(bytes: &[u8]) -> Vec<TlmEntry> {
    let (segments, _) = walk_main_header(bytes).expect("walks");
    let siz = decode_siz(Cursor::new(segments[0].body)).expect("SIZ");
    let mut seen = 0;
    let mut entries = Vec::new();
    for tlm in segments.iter().filter(|s| s.code == marker::TLM) {
        decode_tlm(Cursor::new(tlm.body), &siz, &mut seen, |e| entries.push(e)).expect("TLM");
    }
    entries
}

/// TLM body: `Ztlm`, `Stlm`, then the entry bytes verbatim.
fn tlm_body(stlm: u8, entries: &[u8]) -> Vec<u8> {
    let mut b = vec![0, stlm];
    b.extend_from_slice(entries);
    b
}

/// Length markers are informational, so the parse checks TLM's entries and
/// nothing more. `Stlm = 0x60` is `ST = 2` (two-byte tile indices) and
/// `SP = 1` (four-byte lengths) — the shape `p0_05` carries.
#[test]
fn tlm_records_the_tile_part_lengths() {
    let mut segments = default_header();
    segments.push(seg(
        marker::TLM,
        &tlm_body(0x60, &[0, 0, 0x00, 0x13, 0xFF, 0x4C]),
    ));
    parsed(&segments);
    assert_eq!(
        tlm_entries(&codestream(&segments)),
        vec![TlmEntry {
            tile_index: 0,
            length: 0x0013_FF4C,
        }]
    );
}

/// `ST = 0` omits the tile index — entry order implies it — and `SP = 0`
/// carries two-byte lengths. Entries accumulate across TLM markers in order.
#[test]
fn tlm_indices_can_be_implied_and_lengths_two_bytes() {
    let mut segments = default_header();
    segments.push(seg(marker::TLM, &tlm_body(0x00, &[0x12, 0x34])));
    parsed(&segments);
    assert_eq!(
        tlm_entries(&codestream(&segments)),
        vec![TlmEntry {
            tile_index: 0,
            length: 0x1234,
        }]
    );
}

/// Two TLM markers concatenate: one list of tile-parts, in codestream order.
#[test]
fn tlm_entries_accumulate_across_markers() {
    let mut segments = default_header();
    // ST = 1 (one-byte explicit index), SP = 0: entries `index, len16`.
    segments.push(seg(marker::TLM, &tlm_body(0x10, &[0, 0x00, 0x14])));
    segments.push(seg(marker::TLM, &tlm_body(0x10, &[0, 0x00, 0x2C])));
    parsed(&segments);
    let tlm = tlm_entries(&codestream(&segments));
    assert_eq!(tlm.len(), 2);
    assert_eq!(tlm[0].length, 0x14);
    assert_eq!(tlm[1].length, 0x2C);
}

/// `ST = 3` is undefined (Table A-33). OpenJPEG warns and ignores the TLM
/// chain; as with `Scoc`, rejecting the illegal encoding is stricter.
#[test]
fn tlm_st_3_is_a_marker_error() {
    let mut segments = default_header();
    segments.push(seg(marker::TLM, &tlm_body(0x30, &[0, 0, 0, 0])));
    let bytes = codestream(&segments);
    assert!(matches!(err(&bytes), Error::Marker(_)));
}

/// `Stlm` defines only bits 4–6; a reserved bit set is an illegal encoding.
#[test]
fn tlm_reserved_stlm_bits_are_a_marker_error() {
    for stlm in [0x01u8, 0x08, 0x80] {
        let mut segments = default_header();
        segments.push(seg(marker::TLM, &tlm_body(stlm, &[0, 0x10])));
        let bytes = codestream(&segments);
        assert!(matches!(err(&bytes), Error::Marker(_)), "Stlm {stlm:#04X}");
    }
}

/// A body that does not divide into whole entries is malformed.
#[test]
fn tlm_misaligned_body_is_a_marker_error() {
    let mut segments = default_header();
    segments.push(seg(marker::TLM, &tlm_body(0x60, &[0, 0, 0, 0x13])));
    let bytes = codestream(&segments);
    assert!(matches!(err(&bytes), Error::Marker(_)));
}

/// The subset's grid is a single tile — enforced at SIZ — so an entry naming
/// any other tile points at nothing. OpenJPEG makes the same range check
/// against its tile grid.
#[test]
fn tlm_naming_a_missing_tile_is_a_marker_error() {
    let mut segments = default_header();
    segments.push(seg(marker::TLM, &tlm_body(0x10, &[1, 0x00, 0x14])));
    let bytes = codestream(&segments);
    assert!(matches!(err(&bytes), Error::Marker(_)));
}

/// PLM is validated for its `Zplm` byte and otherwise skipped, exactly as
/// OpenJPEG skips it: its packet-length chains may split across PLM markers
/// mid-entry, so nothing else can be checked per marker. Synthetic fixture —
/// no conformance entry carries PLM (`tests/conformance_corpus.rs` pins that
/// gap): `Zplm = 0`, then one `Nplm = 2` chain of a two-byte packet length.
#[test]
fn plm_parses_and_is_skipped() {
    let mut segments = default_header();
    segments.push(seg(marker::PLM, &[0, 2, 0x85, 0x02]));
    parsed(&segments);
    assert_eq!(tlm_entries(&codestream(&segments)), vec![]);
}

/// A PLM with no `Zplm` byte at all is malformed.
#[test]
fn plm_without_zplm_is_a_marker_error() {
    let mut segments = default_header();
    segments.push(seg(marker::PLM, &[]));
    let bytes = codestream(&segments);
    assert!(matches!(err(&bytes), Error::Marker(_)));
}

/// PLT parses in the tile-part header: `Zplt`, then packet lengths as
/// base-128 byte chains (high bit = another byte follows). The lengths are
/// discarded; the parse only requires whole chains.
#[test]
fn plt_parses_in_the_tile_part_header() {
    // Two packet lengths: 0x282 (two bytes, 0x85 then 0x02) and 0x10 (one).
    let plt = seg(marker::PLT, &[0, 0x85, 0x02, 0x10]);
    let bytes = assemble_with_tile_markers(&default_header(), &[plt], &[1, 2]);
    parse(&bytes).expect("PLT is informational and parses");
}

/// A PLT whose last byte still has the continuation bit set ends mid-entry —
/// malformed, and OpenJPEG's `opj_j2k_read_plt` rejects it the same way.
#[test]
fn plt_ending_mid_entry_is_a_marker_error() {
    let plt = seg(marker::PLT, &[0, 0x85]);
    let bytes = assemble_with_tile_markers(&default_header(), &[plt], &[1, 2]);
    assert!(matches!(perr(&bytes), Error::Marker(_)));
}

/// PLT belongs to the tile-part header alone (A.7.3); in the main header it is
/// a malformed codestream, not a missing feature.
#[test]
fn plt_in_the_main_header_is_a_codestream_error() {
    let mut segments = default_header();
    segments.push(seg(marker::PLT, &[0, 0x10]));
    let bytes = codestream(&segments);
    assert!(matches!(err(&bytes), Error::Codestream(_)));
}

/// PLM belongs to the main header alone (A.7.2); in a tile-part header it is
/// a malformed codestream.
#[test]
fn plm_in_the_tile_part_header_is_a_codestream_error() {
    let plm = seg(marker::PLM, &[0]);
    let bytes = assemble_with_tile_markers(&default_header(), &[plm], &[1, 2]);
    assert!(matches!(perr(&bytes), Error::Codestream(_)));
}

/// `p0_05`'s TLM against the codestream itself: the single entry must name
/// tile 0 with the exact `Psot` its SOT declares (`opj_dump` does not print
/// TLM, so the codestream is the reference here — Ptlm and Psot describe the
/// same span, A.4.2 and A.7.1). Skips where the corpus is absent: it is
/// `exclude`d from the packaged crate.
#[test]
fn tlm_of_p0_05_matches_its_tile_part_length() {
    if crate::skip::excluded() {
        return;
    }
    let path = corpus_dir().join("codestreams/p0_05.j2k");
    let bytes = std::fs::read(&path).expect("read p0_05");

    parse(&bytes).expect("p0_05 parses");
    let tlm = tlm_entries(&bytes);
    assert_eq!(tlm.len(), 1, "one tile-part, one entry");
    assert_eq!(tlm[0].tile_index, 0);

    // Psot: bytes 6..10 of the SOT segment (marker, Lsot, Isot precede it).
    let sot = bytes
        .windows(2)
        .position(|w| w == be16(marker::SOT))
        .expect("SOT");
    let psot = u32::from_be_bytes(bytes[sot + 6..sot + 10].try_into().unwrap());
    assert_eq!(tlm[0].length, psot);
}

// --- The quick tile-header check (issue #256) --------------------------------

/// A small deterministic generator (xorshift64*), so the cases below are the
/// same on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A value in `0..n`.
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn chance(&mut self, one_in: u64) -> bool {
        self.below(one_in) == 0
    }

    fn transform(&mut self) -> Transform {
        if self.chance(2) {
            Transform::Reversible53
        } else {
            Transform::Irreversible97
        }
    }

    /// Decomposition levels: half the time 0 to 3, half the time anything up
    /// to the 32 the standard allows (Table A-15).
    fn levels(&mut self) -> u8 {
        if self.chance(2) {
            self.below(4) as u8
        } else {
            self.below(33) as u8
        }
    }

    /// A quantization for a component of `levels` decomposition levels: most
    /// often one entry short of, at, or one past the `3·NL + 1` it needs, and
    /// otherwise any count up to the 97 of a 32-level decomposition.
    fn quant(&mut self, levels: u8) -> Qcd {
        let style = match self.below(3) {
            0 => QuantStyle::None,
            1 => QuantStyle::ScalarDerived,
            _ => QuantStyle::ScalarExpounded,
        };
        let needed = 3 * u64::from(levels) + 1;
        let steps = if style == QuantStyle::ScalarDerived {
            1
        } else if self.chance(4) {
            1 + self.below(97)
        } else {
            (needed + self.below(3)).saturating_sub(1).clamp(1, 97)
        };
        Qcd {
            style,
            guard_bits: 2,
            steps: vec![(8, 0); steps as usize],
        }
    }

    fn cod(&mut self, components: usize) -> Cod {
        // Drawn in this order so the generated cases stay the same.
        let decomposition_levels = self.levels();
        let multiple_component_transform = components >= 3 && self.chance(3);
        let transform = self.transform();
        Cod {
            progression: Progression::Lrcp,
            layers: 1,
            use_sop: false,
            use_eph: false,
            multiple_component_transform,
            coding: Coding {
                decomposition_levels,
                code_block_width: 4,
                code_block_height: 4,
                code_block_style: 0,
                transform,
                precinct_sizes: vec![],
            },
        }
    }

    fn coding(&mut self) -> Coding {
        Coding {
            decomposition_levels: self.levels(),
            code_block_width: 4,
            code_block_height: 4,
            code_block_style: 0,
            transform: self.transform(),
            precinct_sizes: vec![],
        }
    }

    fn poc(&mut self) -> Vec<PocVolume> {
        let volume = PocVolume {
            res_start: 0,
            res_end: 1,
            comp_start: 0,
            comp_end: 1,
            layer_end: 1,
            progression: Progression::Lrcp,
        };
        // Mostly none, sometimes past the 32-volume budget on its own. A main
        // header past it is discarded by `main_header`; a tile list past it
        // must be refused by both checks.
        let count = if self.chance(3) { self.below(40) } else { 0 };
        vec![volume; count as usize]
    }

    /// A main header the main-header checks accept, or `None`. One in five
    /// has 255 to 300 components, either side of the 257 at which the
    /// component indices of COC, QCC, RGN and POC take two bytes.
    fn main_header(&mut self) -> Option<MainHeader> {
        let components = if self.chance(5) {
            255 + self.below(46) as usize
        } else {
            1 + self.below(6) as usize
        };
        let comp = SizComponent {
            bit_depth: 8,
            signed: false,
            x_sampling: 1,
            y_sampling: 1,
        };
        let mut siz_components = vec![comp; components];
        if components >= 3 && self.chance(6) {
            siz_components[2].bit_depth = 9;
        }
        let siz = Siz {
            x_size: 8,
            y_size: 8,
            x_offset: 0,
            y_offset: 0,
            tile_width: 8,
            tile_height: 8,
            tile_x_offset: 0,
            tile_y_offset: 0,
            components: siz_components,
        };
        let cod = self.cod(components);
        let qcd = self.quant(cod.coding.decomposition_levels);
        let mut header = MainHeader::new(siz, cod, qcd);
        header.poc = self.poc();
        for index in self.named(components) {
            let coding = (!self.chance(3)).then(|| self.coding());
            let params = &mut header.components[index];
            if let Some(coding) = coding {
                params.coding = coding;
            }
            let levels = params.coding.decomposition_levels;
            if !self.chance(3) {
                header.components[index].quant = self.quant(levels);
            }
        }
        (validate_resolved(&header, None).is_ok() && header.poc.len() <= MAX_POC_VOLUMES)
            .then_some(header)
    }

    /// Indices among `components`, each at most once, in a random order:
    /// each one in three of a few components, or up to four of many.
    fn named(&mut self, components: usize) -> Vec<usize> {
        let mut out: Vec<usize> = if components <= 8 {
            (0..components).filter(|_| self.chance(3)).collect()
        } else {
            let count = self.below(5);
            let mut picked: Vec<usize> = (0..count)
                .map(|_| self.below(components as u64) as usize)
                .collect();
            picked.sort_unstable();
            picked.dedup();
            picked
        };
        for i in (1..out.len()).rev() {
            out.swap(i, self.below(i as u64 + 1) as usize);
        }
        out
    }

    /// A tile header over `main`. Each quantization is drawn near what the
    /// component it lands on needs, so both verdicts stay common.
    fn tile_header(&mut self, main: &MainHeader) -> TileHeader {
        let components = main.components.len();
        let poc = self.poc();
        let cod = self.chance(2).then(|| self.cod(components));
        let coc: Vec<(usize, Coding)> = (self.named(components).into_iter())
            .map(|i| (i, self.coding()))
            .collect();
        // The levels component `index` takes in the tile.
        let levels = |index: usize| {
            coc.iter()
                .find(|(i, _)| *i == index)
                .map(|(_, c)| c.decomposition_levels)
                .or(cod.as_ref().map(|c| c.coding.decomposition_levels))
                .unwrap_or(main.components[index].coding.decomposition_levels)
        };
        let qcd_levels = cod
            .as_ref()
            .map_or(main.cod.coding.decomposition_levels, |c| {
                c.coding.decomposition_levels
            });
        let qcd = self.chance(2).then(|| self.quant(qcd_levels));
        let qcc = (self.named(components).into_iter())
            .map(|i| (i, self.quant(levels(i))))
            .collect();
        let rgn = (self.named(components).into_iter())
            .map(|i| (i, self.below(8) as u8))
            .collect();
        TileHeader {
            overrides: Overrides {
                cod,
                qcd,
                coc,
                qcc,
                rgn,
            },
            // As the parser sets it: only a nonempty list can start in the
            // first tile-part.
            poc_in_first_part: !poc.is_empty() && self.chance(2),
            poc,
        }
    }
}

/// How often each verdict came up, overall and on the wide cases.
#[derive(Default, Debug)]
struct Verdicts {
    valid: u32,
    invalid: u32,
    many_valid: u32,
    many_invalid: u32,
    deep_valid: u32,
    deep_invalid: u32,
}

impl Verdicts {
    fn add(&mut self, main: &MainHeader, tile: &TileHeader, valid: bool) {
        let many = main.components.len() >= 257;
        let deep = main
            .components
            .iter()
            .map(|c| c.coding.decomposition_levels)
            .chain(
                tile.overrides
                    .cod
                    .iter()
                    .map(|c| c.coding.decomposition_levels),
            )
            .chain(
                tile.overrides
                    .coc
                    .iter()
                    .map(|(_, c)| c.decomposition_levels),
            )
            .any(|levels| levels > 3);
        let count = |yes: &mut u32, no: &mut u32| *if valid { yes } else { no } += 1;
        count(&mut self.valid, &mut self.invalid);
        if many {
            count(&mut self.many_valid, &mut self.many_invalid);
        }
        if deep {
            count(&mut self.deep_valid, &mut self.deep_invalid);
        }
    }

    /// Both verdicts are common overall, with 257 or more components, and
    /// with more than 3 levels, so no side of the check goes untested.
    fn assert_both(&self, overall: u32, wide: u32) {
        let s = self;
        assert!(
            s.valid > overall
                && s.invalid > overall
                && s.many_valid > wide
                && s.many_invalid > wide
                && s.deep_valid > wide
                && s.deep_invalid > wide,
            "{s:?}"
        );
    }
}

/// The quick check `parse_tiles` runs on every tile agrees with resolving the
/// tile's header in full, the old per-tile check, on 20000 random main and
/// tile headers: every mix of tile COD, QCD, COC, QCC, RGN and POC over main
/// headers with and without their own COCs and QCCs, both wavelets, all
/// three quantization styles, the color transform, 0 to 32 decomposition
/// levels, 1 to 97 step entries, up to 300 components, and tile POCs that
/// start in the first tile-part or only in a later one. The quick check is
/// what lets a tile cost its own markers rather than the component count;
/// any rule it gets wrong shows here as a disagreement.
#[test]
fn the_quick_tile_check_agrees_with_the_full_resolution() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut verdicts = Verdicts::default();
    let mut cases = 0;
    while cases < 20_000 {
        let Some(main) = rng.main_header() else {
            continue;
        };
        cases += 1;
        let tile = rng.tile_header(&main);
        let full = check_tile_in_full(&main, &tile, 0).is_ok();
        let quick = tile_header_is_valid(&main, &OnceCell::new(), &tile);
        assert_eq!(quick, full, "case {cases}: main {main:?}, tile {tile:?}");
        verdicts.add(&main, &tile, full);
    }
    verdicts.assert_both(2000, 200);
}

// The generated headers written out as marker segments (Annex A), for the
// byte-level check below.

/// A component index: one byte below 257 components, two from 257 on.
fn component_index(index: usize, components: usize) -> Vec<u8> {
    if components < 257 {
        vec![index as u8]
    } else {
        be16(index as u16).to_vec()
    }
}

fn transform_byte(transform: Transform) -> u8 {
    match transform {
        Transform::Irreversible97 => 0,
        Transform::Reversible53 => 1,
    }
}

/// `SPcod`/`SPcoc` after the progression fields: levels, code-block size and
/// style, wavelet. Every generated coding has a maximal precinct partition.
fn coding_bytes(coding: &Coding) -> [u8; 5] {
    [
        coding.decomposition_levels,
        coding.code_block_width,
        coding.code_block_height,
        coding.code_block_style,
        transform_byte(coding.transform),
    ]
}

fn cod_segment(cod: &Cod) -> Vec<u8> {
    let mut b = vec![0, cod.progression as u8];
    b.extend_from_slice(&be16(cod.layers));
    b.push(u8::from(cod.multiple_component_transform));
    b.extend_from_slice(&coding_bytes(&cod.coding));
    seg(marker::COD, &b)
}

fn coc_segment(index: usize, coding: &Coding, components: usize) -> Vec<u8> {
    let mut b = component_index(index, components);
    b.push(0);
    b.extend_from_slice(&coding_bytes(coding));
    seg(marker::COC, &b)
}

/// `Sqcd` and the step table, as `decode_quant` reads them.
fn quant_bytes(qcd: &Qcd) -> Vec<u8> {
    let style = match qcd.style {
        QuantStyle::None => 0,
        QuantStyle::ScalarDerived => 1,
        QuantStyle::ScalarExpounded => 2,
    };
    let mut b = vec![(qcd.guard_bits << 5) | style];
    for &(exponent, mantissa) in &qcd.steps {
        if qcd.style == QuantStyle::None {
            b.push(exponent << 3);
        } else {
            b.extend_from_slice(&be16((u16::from(exponent) << 11) | mantissa));
        }
    }
    b
}

fn qcc_segment(index: usize, qcd: &Qcd, components: usize) -> Vec<u8> {
    let mut b = component_index(index, components);
    b.extend_from_slice(&quant_bytes(qcd));
    seg(marker::QCC, &b)
}

fn rgn_segment(index: usize, shift: u8, components: usize) -> Vec<u8> {
    let mut b = component_index(index, components);
    b.extend_from_slice(&[0, shift]);
    seg(marker::RGN, &b)
}

fn poc_segment(volumes: &[PocVolume], components: usize) -> Vec<u8> {
    let mut b = Vec::new();
    for v in volumes {
        b.push(v.res_start);
        b.extend_from_slice(&component_index(usize::from(v.comp_start), components));
        b.extend_from_slice(&be16(v.layer_end));
        b.push(v.res_end);
        b.extend_from_slice(&component_index(usize::from(v.comp_end), components));
        b.push(v.progression as u8);
    }
    seg(marker::POC, &b)
}

/// The main header's segments: SIZ, COD, QCD, a COC or QCC for each
/// component that differs from the defaults, and any POC.
fn main_segments(main: &MainHeader) -> Vec<Vec<u8>> {
    let siz = &main.siz;
    let components = siz.components.len();
    let mut b = be16(0).to_vec();
    for v in [siz.x_size, siz.y_size, siz.x_offset, siz.y_offset] {
        b.extend_from_slice(&v.to_be_bytes());
    }
    let tiles = [
        siz.tile_width,
        siz.tile_height,
        siz.tile_x_offset,
        siz.tile_y_offset,
    ];
    for v in tiles {
        b.extend_from_slice(&v.to_be_bytes());
    }
    b.extend_from_slice(&be16(components as u16));
    for c in &siz.components {
        let ssiz = (c.bit_depth - 1) | (u8::from(c.signed) << 7);
        b.extend_from_slice(&[ssiz, c.x_sampling, c.y_sampling]);
    }
    let mut segments = vec![
        seg(marker::SIZ, &b),
        cod_segment(&main.cod),
        seg(marker::QCD, &quant_bytes(&main.qcd)),
    ];
    let default = &main.cod.coding;
    for (index, params) in main.components.iter().enumerate() {
        if params.coding != *default {
            segments.push(coc_segment(index, &params.coding, components));
        }
        if params.quant != main.qcd {
            segments.push(qcc_segment(index, &params.quant, components));
        }
    }
    if !main.poc.is_empty() {
        segments.push(poc_segment(&main.poc, components));
    }
    segments
}

/// The codestream for `main` with one tile carrying `tile`'s markers. The
/// coding markers and RGN go in the first tile-part. A POC that starts in
/// the first part puts its first half there and the rest, if any, in a
/// second tile-part; any other POC goes in the second tile-part alone.
fn tile_codestream(main: &MainHeader, tile: &TileHeader) -> Vec<u8> {
    let components = main.components.len();
    let mut first = Vec::new();
    if let Some(cod) = &tile.overrides.cod {
        first.push(cod_segment(cod));
    }
    if let Some(qcd) = &tile.overrides.qcd {
        first.push(seg(marker::QCD, &quant_bytes(qcd)));
    }
    for (index, coding) in &tile.overrides.coc {
        first.push(coc_segment(*index, coding, components));
    }
    for (index, qcd) in &tile.overrides.qcc {
        first.push(qcc_segment(*index, qcd, components));
    }
    for &(index, shift) in &tile.overrides.rgn {
        first.push(rgn_segment(index, shift, components));
    }
    let mut later = Vec::new();
    if tile.poc_in_first_part {
        let split = tile.poc.len().div_ceil(2);
        first.push(poc_segment(&tile.poc[..split], components));
        if split < tile.poc.len() {
            later.push(poc_segment(&tile.poc[split..], components));
        }
    } else if !tile.poc.is_empty() {
        later.push(poc_segment(&tile.poc, components));
    }
    let mut parts = vec![first];
    if !later.is_empty() {
        parts.push(later);
    }

    let mut bytes = be16(marker::SOC).to_vec();
    for s in main_segments(main) {
        bytes.extend_from_slice(&s);
    }
    let data = [0u8];
    for (at, markers) in parts.iter().enumerate() {
        let markers = markers.concat();
        let psot = psot_for(&data) + markers.len() as u32;
        bytes.extend_from_slice(&synth::sot(0, psot, at as u8, parts.len() as u8));
        bytes.extend_from_slice(&markers);
        bytes.extend_from_slice(&be16(marker::SOD));
        bytes.extend_from_slice(&data);
    }
    bytes.extend_from_slice(&be16(marker::EOC));
    bytes
}

/// The same agreement from the bytes: 5000 generated header pairs are written
/// out as codestreams, and `parse` accepts one exactly when the full
/// resolution accepts its pair, reading the main and tile headers back as
/// generated. This reaches what the struct-level check cannot: the two-byte
/// component indices from 257 components on, and a tile POC split across
/// tile-parts or carried only by a later one.
#[test]
fn the_quick_tile_check_agrees_with_the_full_resolution_from_the_bytes() {
    let mut rng = Rng(0xD1B5_4A32_D192_ED03);
    let mut verdicts = Verdicts::default();
    let mut cases = 0;
    while cases < 5_000 {
        let Some(main) = rng.main_header() else {
            continue;
        };
        cases += 1;
        let tile = rng.tile_header(&main);
        let full = check_tile_in_full(&main, &tile, 0);
        let bytes = tile_codestream(&main, &tile);
        match parse(&bytes) {
            Ok(cs) => {
                assert!(full.is_ok(), "case {cases}: parsed, but {full:?}");
                assert_eq!(cs.header, main, "case {cases}: main header");
                assert_eq!(cs.tiles[0].header, tile, "case {cases}: tile header");
            }
            Err(e) => assert!(full.is_err(), "case {cases}: refused with {e}"),
        }
        verdicts.add(&main, &tile, full.is_ok());
    }
    verdicts.assert_both(500, 50);
}

/// A tile-part COC alone, with no tile COD or QCD, still overrides the coding
/// of the component it names: the tile decodes with 2 levels where the main
/// header has 5. A tile with markers of its own is never the main header
/// borrowed.
#[test]
fn a_tile_part_coc_alone_overrides_its_component() {
    let coc = seg(marker::COC, &coc_body(&[0], 0, 2, 4, 4, 0, 1));
    let bytes = assemble_with_tile_markers(&default_header(), &[coc], &[1, 2]);
    let cs = parse(&bytes).expect("parse");
    let tile = cs.tile_header(0).expect("resolve tile 0");
    assert_eq!(tile.components[0].coding.decomposition_levels, 2);
    assert_eq!(cs.header.components[0].coding.decomposition_levels, 5);
}

/// A tile-part QCC alone overrides the quantization of the component it
/// names, as the COC does its coding.
#[test]
fn a_tile_part_qcc_alone_overrides_its_component() {
    let qcc = seg(marker::QCC, &{
        let mut b = vec![0u8];
        b.extend_from_slice(&qcd_none(2, &[9; 16]));
        b
    });
    let bytes = assemble_with_tile_markers(&default_header(), &[qcc], &[1, 2]);
    let cs = parse(&bytes).expect("parse");
    let tile = cs.tile_header(0).expect("resolve tile 0");
    assert_eq!(tile.components[0].quant.steps[0], (9, 0));
    assert_eq!(cs.header.components[0].quant.steps[0], (8, 0));
}

/// A.6 allows one COC and one QCC per component in a tile-part header, as in
/// the main header; a second one for the same component is malformed.
#[test]
fn a_second_tile_part_coc_or_qcc_for_one_component_is_a_codestream_error() {
    let coc = seg(marker::COC, &coc_body(&[0], 0, 2, 4, 4, 0, 1));
    let qcc = seg(marker::QCC, &{
        let mut b = vec![0u8];
        b.extend_from_slice(&qcd_none(2, &[8; 16]));
        b
    });
    for (name, marker) in [("COC", coc), ("QCC", qcc)] {
        let bytes =
            assemble_with_tile_markers(&default_header(), &[marker.clone(), marker], &[1, 2]);
        match perr(&bytes) {
            Error::Codestream(m) => assert!(m.message().contains("duplicate"), "{name}: {m}"),
            other => panic!("{name}: {other}"),
        }
    }
}

/// `ST = 0` implies each entry's tile by its place among every TLM entry,
/// across markers, so in a one-tile grid a second entry, even in a second
/// marker, names tile 1, which the grid does not hold.
#[test]
fn tlm_implied_indices_count_across_markers() {
    let mut segments = default_header();
    segments.push(seg(marker::TLM, &tlm_body(0x00, &[0x12, 0x34])));
    segments.push(seg(marker::TLM, &tlm_body(0x00, &[0x12, 0x34])));
    match err(&codestream(&segments)) {
        Error::Marker(m) => assert!(m.message().contains("names tile 1"), "{m}"),
        other => panic!("{other}"),
    }
}

/// Every duplicate-marker message, in both headers, word for word, through
/// `crate::decode`. The main header and the tile-part header share one
/// override reader; the tile-part header's messages carry the
/// "in the tile-part header" suffix and the main header's do not.
///
/// The last two cases pin which fault a second, malformed COD reports: the
/// main header refuses the duplicate before it reads the body, and a tile-part
/// header reads the body first.
#[test]
fn duplicate_override_messages_are_pinned_for_both_headers() {
    let coc = seg(marker::COC, &coc_body(&[0], 0, 2, 4, 4, 0, 1));
    let qcc = seg(marker::QCC, &{
        let mut b = vec![0u8];
        b.extend_from_slice(&qcd_none(2, &[8; 16]));
        b
    });
    let rgn = seg(marker::RGN, &rgn_body(&[0], 0, 3));
    let cod = seg(marker::COD, &cod_default(1));
    let qcd = seg(marker::QCD, &qcd_none(2, &[8; 16]));
    // A COD with the reserved progression order 9.
    let bad_cod = seg(marker::COD, &cod_body(0, 9, 1, 0, 5, 4, 4, 0, 1));

    let main_with = |extra: &[Vec<u8>]| {
        let mut header = default_header();
        header.extend_from_slice(extra);
        assemble_with_tile_markers(&header, &[], &[1, 2])
    };
    let tile_with =
        |markers: &[Vec<u8>]| assemble_with_tile_markers(&default_header(), markers, &[1, 2]);
    let twice = |m: &Vec<u8>| [m.clone(), m.clone()];

    let rows: Vec<(&str, Vec<u8>, &str)> = vec![
        (
            "main COD",
            main_with(std::slice::from_ref(&cod)),
            "duplicate `COD` marker",
        ),
        (
            "main QCD",
            main_with(std::slice::from_ref(&qcd)),
            "duplicate `QCD` marker",
        ),
        (
            "main COC",
            main_with(&twice(&coc)),
            "duplicate `COC` marker for component 0",
        ),
        (
            "main QCC",
            main_with(&twice(&qcc)),
            "duplicate `QCC` marker for component 0",
        ),
        (
            "main RGN",
            main_with(&twice(&rgn)),
            "duplicate `RGN` marker for component 0",
        ),
        (
            "tile COD",
            tile_with(&twice(&cod)),
            "duplicate `COD` marker in the tile-part header",
        ),
        (
            "tile QCD",
            tile_with(&twice(&qcd)),
            "duplicate `QCD` marker in the tile-part header",
        ),
        (
            "tile COC",
            tile_with(&twice(&coc)),
            "duplicate `COC` marker for component 0 in the tile-part header",
        ),
        (
            "tile QCC",
            tile_with(&twice(&qcc)),
            "duplicate `QCC` marker for component 0 in the tile-part header",
        ),
        (
            "tile RGN",
            tile_with(&twice(&rgn)),
            "duplicate `RGN` marker for component 0 in the tile-part header",
        ),
        (
            "later tile-part RGN",
            tile_parts(
                &default_header(),
                &[(0, 0, 2, vec![]), (0, 1, 2, vec![rgn.clone()])],
            ),
            "marker 0xFF5E appears in a tile-part header other than the first; \
             the coding-parameter overrides belong to the first tile-part of a tile",
        ),
        (
            "main malformed second COD",
            main_with(std::slice::from_ref(&bad_cod)),
            "duplicate `COD` marker",
        ),
    ];
    for (name, bytes, expected) in rows {
        match crate::decode(&bytes) {
            Err(Error::Codestream(m)) => assert_eq!(m.message(), expected, "{name}"),
            other => panic!("{name}: {other:?}"),
        }
    }
    match crate::decode(&tile_with(&[cod, bad_cod])) {
        Err(Error::Marker(m)) => assert_eq!(m.message(), "reserved progression order 9"),
        other => panic!("tile malformed second COD: {other:?}"),
    }
}

// --- CAP, CPF and the block-coder guard (issue #340) -----------------------

/// `Pcap` with only bit 2 (from the MSB) set: a Part 2 capability.
const PART2_PCAP: u32 = 1 << 30;

/// A CAP body: `Pcap`, then one `Ccap` word per set bit.
fn cap_body(pcap: u32, ccap: &[u16]) -> Vec<u8> {
    let mut b = pcap.to_be_bytes().to_vec();
    for &word in ccap {
        b.extend_from_slice(&be16(word));
    }
    b
}

/// A CAP body that signals Part 15 only, with `Ccap15`.
fn cap15(ccap15: u16) -> Vec<u8> {
    cap_body(PCAP_PART15, &[ccap15])
}

/// `Ccap15` bit 12 at 0 says the codestream holds no `RGN` (T.814 A.3.4),
/// so a main-header `RGN` is refused, before or after the `CAP`. With the
/// bit set, or with no Part 15 `CAP` at all, the same `RGN` is read.
#[test]
fn a_main_header_rgn_against_a_rgn_free_cap_is_marker() {
    let rgn = || seg(marker::RGN, &rgn_body(&[0], 0, 4));
    let cap = |ccap15| seg(marker::CAP, &cap15(ccap15));
    let [siz, cod, qcd] = <[Vec<u8>; 3]>::try_from(default_header()).unwrap();
    for segments in [
        [siz.clone(), cap(0x0003), rgn(), cod.clone(), qcd.clone()],
        [siz.clone(), rgn(), cap(0x0003), cod.clone(), qcd.clone()],
        [siz.clone(), rgn(), cod.clone(), qcd.clone(), cap(0x0003)],
    ] {
        let e = err(&codestream(&segments));
        assert!(
            matches!(&e, Error::Marker(m) if m.message().contains("`Ccap15` bit 12 is 0")),
            "got {e:?}"
        );
    }
    for segments in [
        [siz.clone(), cap(0x1003), rgn(), cod.clone(), qcd.clone()],
        [siz.clone(), rgn(), cod.clone(), qcd.clone(), cap(0x1003)],
    ] {
        assert_eq!(parsed(&segments).components[0].roi_shift, 4);
    }
    let header = parsed(&[
        siz.clone(),
        seg(marker::CAP, &cap_body(0, &[])),
        rgn(),
        cod,
        qcd,
    ]);
    assert_eq!(header.components[0].roi_shift, 4);
}

/// A tile-part `RGN` is held to the main header's `CAP` the same way.
#[test]
fn a_tile_part_rgn_against_a_rgn_free_cap_is_marker() {
    let rgn = seg(marker::RGN, &rgn_body(&[0], 0, 4));
    let mut header = default_header();
    header.insert(1, seg(marker::CAP, &cap15(0x0003)));
    let bytes = assemble_with_tile_markers(&header, std::slice::from_ref(&rgn), &[1, 2]);
    let e = parse(&bytes).expect_err("RGN-free CAP");
    assert!(
        matches!(&e, Error::Marker(m) if m.message().contains("`Ccap15` bit 12 is 0")),
        "got {e:?}"
    );

    header[1] = seg(marker::CAP, &cap15(0x1003));
    let bytes = assemble_with_tile_markers(&header, &[rgn], &[1, 2]);
    let cs = parse(&bytes).expect("CAP allows RGN");
    assert_eq!(cs.tile_header(0).unwrap().components[0].roi_shift, 4);
}

/// A CAP and a CPF beside Part 1 code-blocks parse and are kept: the style
/// bits, not CAP, decide the block coder.
#[test]
fn cap_and_cpf_are_read_and_kept() {
    let header = parsed(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::CAP, &cap15(0x0003)),
        seg(marker::CPF, &[0, 2]),
        seg(marker::COD, &cod_default(1)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]);
    assert_eq!(header.ccap15, Some(markers::Ccap15(0x0003)));
    assert_eq!(header.cpf, Some(markers::Cpf { words: vec![2] }));

    // A CAP that signals no capability at all carries no `Ccap` word.
    let header = parsed(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::CAP, &cap_body(0, &[])),
        seg(marker::COD, &cod_default(1)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]);
    assert_eq!((header.ccap15, header.cpf), (None, None));

    // No CAP, no CPF.
    let header = parsed(&default_header());
    assert_eq!((header.ccap15, header.cpf), (None, None));
}

#[test]
fn a_cap_whose_length_disagrees_with_pcap_is_marker() {
    for body in [
        vec![],
        vec![0, 2],
        vec![0, 2, 0, 0],               // Part 15 set, no `Ccap15`
        cap_body(0, &[3]),              // no part set, one word
        cap_body(PCAP_PART15, &[3, 3]), // one part set, two words
    ] {
        let e = err(&header_with(&seg(marker::CAP, &body)));
        let Error::Marker(message) = &e else {
            panic!("{body:?}: got {e:?}")
        };
        assert!(message.message().contains("`CAP`"), "{message}");
    }
}

#[test]
fn a_cap_signaling_another_part_is_unsupported_naming_it() {
    for (pcap, part) in [(PART2_PCAP, 2), (PCAP_PART15 | 1 << 15, 17)] {
        let words = vec![0; pcap.count_ones() as usize];
        let e = err(&header_with(&seg(marker::CAP, &cap_body(pcap, &words))));
        let Error::Unsupported(message) = &e else {
            panic!("{pcap:#010X}: got {e:?}")
        };
        assert!(
            message
                .message()
                .contains(&format!("ISO/IEC 15444-{part},")),
            "{message}"
        );
    }
    // Part 1 has no extended capabilities and no part past 17 exists, so
    // those bits are named as bits, not as parts.
    for (pcap, bit) in [(1u32 << 31, 1), (1 << 14, 18), (1, 32)] {
        let words = vec![0; pcap.count_ones() as usize];
        let e = err(&header_with(&seg(marker::CAP, &cap_body(pcap, &words))));
        let Error::Unsupported(message) = &e else {
            panic!("{pcap:#010X}: got {e:?}")
        };
        assert!(
            message.message().contains(&format!(
                "`Pcap` bit {bit}, counted from the MSB, which names no part"
            )),
            "{message}"
        );
    }
}

/// MULTIHT is refused; the HTONLY, HTDECLARED and MIXED coder sets are read,
/// with every other `Ccap15` bit kept as it is, reserved ones included.
#[test]
fn multiht_is_unsupported_and_every_other_ccap15_is_kept() {
    let e = err(&header_with(&seg(marker::CAP, &cap15(0x2000 | 0x0003))));
    let Error::Unsupported(message) = &e else {
        panic!("got {e:?}")
    };
    assert!(message.message().contains("MULTIHT"), "{message}");

    for ccap15 in [0x0000, 0x8000, 0xC000, 0x4000, 0x07C0, 0xDFFF] {
        let header = parsed(&[
            seg(marker::SIZ, &one_component()),
            seg(marker::CAP, &cap15(ccap15)),
            seg(marker::COD, &cod_default(1)),
            seg(marker::QCD, &qcd_none(2, &[8; 16])),
        ]);
        assert_eq!(header.ccap15, Some(markers::Ccap15(ccap15)));
    }
}

#[test]
fn a_second_cap_or_cpf_is_codestream() {
    for (code, body) in [(marker::CAP, cap15(3)), (marker::CPF, vec![0, 2])] {
        let twice = [seg(code, &body), seg(code, &body)].concat();
        let e = err(&header_with(&twice));
        let Error::Codestream(message) = &e else {
            panic!("{code:#06X}: got {e:?}")
        };
        assert!(message.message().contains("duplicate"), "{message}");
    }
}

#[test]
fn a_cpf_that_is_not_whole_words_is_marker() {
    for body in [&[][..], &[0][..], &[0, 2, 0][..]] {
        let e = err(&header_with(&seg(marker::CPF, body)));
        let Error::Marker(message) = &e else {
            panic!("{body:?}: got {e:?}")
        };
        assert!(message.message().contains("`CPF`"), "{message}");
    }
    // Several words, the last zero, are read as they are: T.814 A.6 asks the
    // encoder for the shortest form, and the profile changes no sample.
    let header = parsed(&[
        seg(marker::SIZ, &one_component()),
        seg(marker::CPF, &[0, 2, 0, 0]),
        seg(marker::COD, &cod_default(1)),
        seg(marker::QCD, &qcd_none(2, &[8; 16])),
    ]);
    assert_eq!(header.cpf.map(|c| c.words), Some(vec![2, 0]));
}

#[test]
fn cap_or_cpf_in_a_tile_part_header_is_codestream() {
    for (code, body) in [(marker::CAP, cap15(3)), (marker::CPF, vec![0, 2])] {
        let bytes = assemble_with_tile_markers(&default_header(), &[seg(code, &body)], &[0]);
        let e = perr(&bytes);
        let Error::Codestream(message) = &e else {
            panic!("{code:#06X}: got {e:?}")
        };
        assert!(message.message().contains("tile-part header"), "{message}");
    }
}

/// The block-coder guard reads the style bits alone, whether or not the
/// codestream signals Part 15: with a CAP, and with none and `Rsiz` 0. An HT
/// or MIXED style parses either way and the mixed-mode bit without the HT
/// bit, a reserved value, is refused as `Marker` either way. OpenJPEG 2.5.0
/// decodes the HT shapes, reading the style bits alone.
#[test]
fn an_ht_or_mixed_style_parses_and_bit_7_alone_is_reserved_with_or_without_cap() {
    for style in [0x40, 0x48, 0xC0, 0xC8, 0x80] {
        for cap in [None, Some(seg(marker::CAP, &cap15(0x0003)))] {
            let mut segments = vec![seg(marker::SIZ, &one_component())];
            segments.extend(cap.clone());
            segments.push(seg(marker::COD, &cod_body(0, 0, 1, 0, 5, 4, 4, style, 1)));
            segments.push(seg(marker::QCD, &qcd_none(2, &[8; 16])));
            let bytes = codestream(&segments);
            if style & 0x40 != 0 {
                let (header, _, _) = parse_main_header(&bytes)
                    .unwrap_or_else(|e| panic!("{style:#04X}, CAP {}: {e:?}", cap.is_some()));
                assert_eq!(header.cod.coding.code_block_style, style);
                continue;
            }
            let e = err(&bytes);
            let Error::Marker(message) = &e else {
                panic!("{style:#04X}, CAP {}: got {e:?}", cap.is_some())
            };
            assert_eq!(
                message.message(),
                "`COD` sets reserved code-block style bit 0x80 without 0x40"
            );
        }
    }
}

/// A tile-part COD or COC goes through the same guard as the main header's:
/// the mixed-mode bit alone is a reserved value, and MIXED with bypass or
/// termall is malformed, both `Marker`.
#[test]
fn a_tile_part_style_goes_through_the_block_coder_guard() {
    for (style, reserved) in [(0x80, true), (0xC1, false), (0xC4, false)] {
        let cod = seg(marker::COD, &cod_body(0, 0, 1, 0, 5, 4, 4, style, 1));
        let coc = seg(marker::COC, &coc_body(&[0], 0, 5, 4, 4, style, 1));
        for (name, tile_marker) in [("`COD`", cod), ("`COC`", coc)] {
            let bytes = assemble_with_tile_markers(&default_header(), &[tile_marker], &[0]);
            let e = perr(&bytes);
            let message = match (&e, reserved) {
                (Error::Marker(m), true) => {
                    assert!(m.message().contains("reserved code-block style bit"), "{m}");
                    m
                }
                (Error::Marker(m), false) => {
                    assert!(m.message().contains("MIXED"), "{m}");
                    m
                }
                _ => panic!("{style:#04X} {name}: got {e:?}"),
            };
            assert!(message.message().contains(name), "{message}");
        }
    }
}

/// The guard runs as each segment is read, so a main header cut after a COD
/// it refuses is refused for the style, not reported as incomplete: more
/// bytes could not make it decode.
#[test]
fn a_cut_header_holding_a_refused_style_is_refused_not_incomplete() {
    for style in [0x80, 0xC1] {
        let mut bytes = be16(marker::SOC).to_vec();
        bytes.extend_from_slice(&seg(marker::SIZ, &one_component()));
        bytes.extend_from_slice(&seg(marker::COD, &cod_body(0, 0, 1, 0, 5, 4, 4, style, 1)));
        // A QCD cut inside its body.
        bytes.extend_from_slice(&seg(marker::QCD, &qcd_none(2, &[8; 16]))[..6]);
        let e = err(&bytes);
        assert!(
            matches!(e, Error::Unsupported(_) | Error::Marker(_)),
            "{style:#04X}: got {e:?}"
        );
    }
}

/// `Ccap15` bits 15-14 at `10` (HTDECLARED, ISO/IEC 15444-15 A.3.2) say no
/// code-block style sets bit 7, so a MIXED style under them is `Marker`,
/// whether `CAP` comes before or after the COD, or a COC or a tile-part
/// marker sets it. `00` (HTONLY) allows a MIXED style (A.3.2 NOTE), and `11`
/// and no `CAP` allow MIXED.
#[test]
fn a_mixed_style_under_an_htdeclared_cap_is_marker() {
    let cap = |ccap15| seg(marker::CAP, &cap15(ccap15));
    let mixed_cod = seg(marker::COD, &cod_body(0, 0, 1, 0, 5, 4, 4, 0xC0, 1));
    let qcd = seg(marker::QCD, &qcd_none(2, &[8; 16]));
    let siz = seg(marker::SIZ, &one_component());
    let refused = |bytes: &[u8], e: Error| {
        let Error::Marker(message) = &e else {
            panic!("got {e:?} for {bytes:02X?}")
        };
        assert!(
            message.message().contains("HTDECLARED") || message.message().contains("15-14"),
            "{message}"
        );
    };
    for header in [
        vec![siz.clone(), cap(0x8000), mixed_cod.clone(), qcd.clone()],
        vec![siz.clone(), mixed_cod.clone(), cap(0x8000), qcd.clone()],
        vec![
            siz.clone(),
            cap(0x8000),
            seg(marker::COD, &cod_default(1)),
            seg(marker::COC, &coc_body(&[0], 0, 5, 4, 4, 0xC0, 1)),
            qcd.clone(),
        ],
    ] {
        let bytes = codestream(&header);
        refused(&bytes, err(&bytes));
    }
    // In a tile-part header: the tile's resolved style is checked.
    let main = vec![
        siz.clone(),
        cap(0x8000),
        seg(marker::COD, &cod_default(1)),
        qcd.clone(),
    ];
    let tile = seg(marker::COC, &coc_body(&[0], 0, 5, 4, 4, 0xC0, 1));
    let bytes = assemble_with_tile_markers(&main, &[tile], &[0]);
    let cs = parse(&bytes).expect("parse");
    refused(&bytes, cs.tile_header(0).expect_err("resolve tile 0"));
    // HTDECLARED with an HT or Part 1 style is fine, and so are the other
    // coder sets with MIXED.
    for (ccap15, style) in [
        (0x8000, 0x40),
        (0x8000, 0x00),
        (0x0000, 0xC0),
        (0xC000, 0xC0),
    ] {
        parsed(&[
            siz.clone(),
            cap(ccap15),
            seg(marker::COD, &cod_body(0, 0, 1, 0, 5, 4, 4, style, 1)),
            qcd.clone(),
        ]);
    }
}

/// `Ccap15` and `CPFnum` of the HT conformance codestreams, as the
/// `jp2codestream.py` logs of the WG1 htj2k-codestreams repository record them
/// (commit f6b9ede, `descriptions_htj2k_profile0/` and `_profile1/`,
/// `<name>syntax.txt`: "Extended capabilities for part 15" and
/// "Corresponding Profile"). `ds0_ht_06_b15` has no log. `None` is a file
/// with no CPF.
#[rustfmt::skip]
const HT_LOGS: &[(&str, u16, Option<u64>)] = &[
    ("ds0_hm_06_b11", 0xd823, Some(2)), ("ds0_hm_06_b18", 0xd82a, Some(2)),
    ("ds0_hm_15_b8", 0xd800, Some(1)), ("ds0_ht_01_b11", 0x0003, Some(1)),
    ("ds0_ht_02_b11", 0x0023, Some(1)), ("ds0_ht_02_b12", 0x0024, Some(1)),
    ("ds0_ht_03_b11", 0x1803, Some(1)), ("ds0_ht_03_b14", 0x1806, Some(1)),
    ("ds0_ht_04_b11", 0x0023, Some(1)), ("ds0_ht_04_b12", 0x0024, Some(1)),
    ("ds0_ht_05_b11", 0x0023, Some(1)), ("ds0_ht_05_b12", 0x0024, Some(1)),
    ("ds0_ht_06_b11", 0x1823, Some(2)), ("ds0_ht_06_b18", 0x182a, Some(2)),
    ("ds0_ht_07_b11", 0x0803, Some(1)), ("ds0_ht_07_b15", 0x0807, Some(1)),
    ("ds0_ht_07_b16", 0x0808, Some(1)), ("ds0_ht_08_b11", 0x0003, Some(1)),
    ("ds0_ht_08_b15", 0x0007, Some(1)), ("ds0_ht_08_b16", 0x0008, Some(1)),
    ("ds0_ht_09_b11", 0x0023, None), ("ds0_ht_10_b11", 0x0003, Some(1)),
    ("ds0_ht_11_b10", 0x0002, Some(1)), ("ds0_ht_12_b11", 0x0003, Some(1)),
    ("ds0_ht_13_b11", 0x1003, Some(1)), ("ds0_ht_14_b11", 0x0003, None),
    ("ds0_ht_15_b11", 0x1803, Some(1)), ("ds0_ht_15_b14", 0x1806, Some(1)),
    ("ds0_ht_16_b11", 0x0003, None), ("ds1_ht_01_b11", 0x0023, Some(2)),
    ("ds1_ht_01_b12", 0x0024, Some(2)), ("ds1_ht_02_b11", 0x0823, Some(2)),
    ("ds1_ht_02_b12", 0x0824, Some(2)), ("ds1_ht_03_b11", 0x0023, Some(2)),
    ("ds1_ht_03_b12", 0x0024, Some(2)), ("ds1_ht_04_b9", 0x0821, Some(2)),
    ("ds1_ht_05_b11", 0x0823, Some(2)), ("ds1_ht_06_b11", 0x0023, Some(2)),
    ("ds1_ht_07_b11", 0x0003, Some(2)), ("hifi_ht1_02", 0x0026, None),
];

/// The magnitude bound `B` that `Ccap15` bits 0-4 signal (T.814 A.3.7).
fn magnitude_bound(ccap15: u16) -> u32 {
    markers::Ccap15(ccap15).magnitude_bound()
}

/// `B` at each edge of A.3.7's cases, and in Table 4 (8.7.3): MAGB0 is 8,
/// MAGB19 is 27, MAGB20 is 31, MAGB30 is 71 and MAGB31 is 74. The other
/// bits do not change it.
#[test]
fn ccap15_magnitude_bound_follows_a_3_7() {
    for (p, b) in [
        (0, 8),
        (1, 9),
        (3, 11),
        (19, 27),
        (20, 31),
        (21, 35),
        (30, 71),
        (31, 74),
    ] {
        assert_eq!(magnitude_bound(p), b, "P = {p}");
        assert_eq!(
            magnitude_bound(0xFFE0 | p),
            b,
            "P = {p} with every other bit set"
        );
    }
}

/// `Ccap15` bit 12 alone says whether `RGN` markers may be present.
#[test]
fn ccap15_bit_12_is_the_rgn_bit() {
    assert!(markers::Ccap15(0x1000).rgn());
    assert!(!markers::Ccap15(0xEFFF).rgn());
}

/// `CPFnum = -1 + Σ Pcpf_i · 2^(16(i-1))` (T.814 A.6), for the short `CPF`s
/// of the corpus.
fn cpf_number(cpf: &markers::Cpf) -> u64 {
    assert!(cpf.words.len() <= 4, "{cpf:?}");
    let sum = (cpf.words.iter().rev()).fold(0u64, |acc, &w| (acc << 16) | u64::from(w));
    sum - 1
}

/// Every HT conformance codestream: its CAP and CPF decode to the values its
/// log records, and the whole header parses, the MIXED files' included.
#[test]
fn the_ht_corpus_decodes_its_cap_and_cpf_and_parses() {
    if crate::skip::excluded() {
        return;
    }
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/conformance/ht/codestreams");
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|entry| {
            let name = entry.unwrap().file_name().into_string().unwrap();
            name.strip_suffix(".j2k")
                .expect("only .j2k files")
                .to_owned()
        })
        .collect();
    names.sort();
    assert_eq!(names.len(), 41);

    let mut decoded = std::collections::BTreeMap::new();
    for name in &names {
        let bytes = std::fs::read(dir.join(format!("{name}.j2k"))).unwrap();
        let (segments, end) = walk_main_header(&bytes).expect(name);
        end.expect(name);
        let caps: Vec<_> = segments.iter().filter(|s| s.code == marker::CAP).collect();
        assert_eq!(caps.len(), 1, "{name}");
        let ccap15 = decode_cap(Cursor::new(caps[0].body))
            .unwrap_or_else(|e| panic!("{name}: {e}"))
            .unwrap_or_else(|| panic!("{name}: CAP signals no Part 15 capability"))
            .0;
        let cpf = (segments.iter())
            .find(|s| s.code == marker::CPF)
            .map(|s| cpf_number(&decode_cpf(Cursor::new(s.body)).expect(name)));
        decoded.insert(name.as_str(), (ccap15, cpf));

        if let Err(e) = parse_main_header(&bytes) {
            panic!("{name}: {e:?}");
        }
    }

    for &(name, ccap15, cpf) in HT_LOGS {
        assert_eq!(decoded.remove(name), Some((ccap15, cpf)), "{name}");
    }
    // The one file with no log: its bound is the 15 of its name, and its
    // `_b11` and `_b18` siblings differ from it only in that bound.
    let (b15, cpf) = decoded.remove("ds0_ht_06_b15").expect("ds0_ht_06_b15");
    assert_eq!(magnitude_bound(b15), 15);
    for (sibling, bound) in [("ds0_ht_06_b11", 11), ("ds0_ht_06_b18", 18)] {
        let &(_, ccap15, sibling_cpf) = HT_LOGS.iter().find(|e| e.0 == sibling).unwrap();
        assert_eq!(magnitude_bound(ccap15), bound, "{sibling}");
        assert_eq!(ccap15 & !0x1F, b15 & !0x1F, "{sibling}");
        assert_eq!(sibling_cpf, cpf, "{sibling}");
    }
    assert!(decoded.is_empty(), "files with no log: {decoded:?}");
}

/// `check_sot_length` gives, for every `Lsot` other than 10, the error the
/// marker-segment reader gives for the whole segment, whatever it holds,
/// on every prefix that holds `Lsot`, and no error for `Lsot` 10 or a cut
/// before `Lsot`.
#[test]
fn check_sot_length_gives_the_whole_segments_error() {
    let reference = |bytes: &[u8]| {
        let mut cur = Cursor::at(bytes, 2);
        segment(&mut cur)
            .and_then(decode_sot)
            .err()
            .map(|e| format!("{e:?}"))
    };
    let with = |lsot: u16, fill: u8| {
        let mut out = vec![0xFF, 0x90];
        out.extend_from_slice(&lsot.to_be_bytes());
        out.resize(2 + usize::from(lsot.max(2)), fill);
        out
    };
    for lsot in (0..=300).chain([1000, 65534, 65535]) {
        for fill in [0x00, 0xFF] {
            let whole = with(lsot, fill);
            let expected = reference(&whole);
            assert_eq!(expected.is_none(), lsot == 10, "Lsot {lsot}");
            for cut in [4, 5, 11, 12, 13, whole.len()] {
                let bytes = &whole[..cut.min(whole.len())];
                assert_eq!(
                    check_sot_length(bytes, 0).err().map(|e| format!("{e:?}")),
                    expected,
                    "Lsot {lsot}, {cut} bytes"
                );
            }
            for cut in 0..4 {
                assert!(check_sot_length(&whole[..cut], 0).is_ok(), "Lsot {lsot}");
            }
        }
    }
    // Not a `SOT`: left to the walk.
    assert!(check_sot_length(&[0xFF, 0x91, 0, 11], 0).is_ok());
}

/// The `SOT` that `sot_at` reads directly, or `None`, exactly where the
/// marker-segment reader would give it: `segment` and `decode_sot` admit
/// only `Lsot` 10 and a whole segment.
#[test]
fn sot_at_reads_what_decode_sot_admits() {
    let reference = |bytes: &[u8], offset: usize| {
        if read_u16(bytes, offset) != Some(marker::SOT) {
            return None;
        }
        let mut cur = Cursor::at(bytes, offset + 2);
        let sot = segment(&mut cur).and_then(decode_sot).ok()?;
        Some((sot, cur.pos))
    };
    let fields = |found: Option<(Sot, usize)>| {
        found.map(|(sot, pos)| {
            (
                sot.tile_index,
                sot.psot,
                sot.tile_part_index,
                sot.num_tile_parts,
                pos,
            )
        })
    };
    let body = [0x00, 0x03, 0x00, 0x00, 0x01, 0x20, 0x01, 0x02];
    let with_len = |lsot: u16, body: &[u8]| {
        let mut out = vec![0xFF, 0x90];
        out.extend_from_slice(&lsot.to_be_bytes());
        out.extend_from_slice(body);
        out
    };
    let whole = with_len(10, &body);
    let mut cases = vec![
        // A whole `SOT`, then more bytes.
        [whole.as_slice(), &[0xFF, 0x93, 0, 0]].concat(),
        // At the very end of the buffer.
        whole.clone(),
        // Cut at 11 bytes.
        whole[..11].to_vec(),
        // `Lsot` 9 and 11, with bytes after them.
        [with_len(9, &body[..7]), vec![0x02, 0xFF, 0x93]].concat(),
        [
            with_len(11, &[&body[..], &[0x00]].concat()),
            vec![0xFF, 0x93],
        ]
        .concat(),
        // `Lsot` below 2.
        [with_len(0, &body), vec![0; 4]].concat(),
        [with_len(1, &body), vec![0; 4]].concat(),
    ];
    // A first pair that is not `FF90`.
    for marker in [[0xFF, 0x91], [0xFE, 0x90], [0x90, 0xFF], [0xFF, 0xD9]] {
        let mut case = whole.clone();
        case[..2].copy_from_slice(&marker);
        cases.push(case);
    }
    for case in &cases {
        // At the start, and after other bytes; whole, and cut at 12 and 11
        // bytes from the offset.
        let shifted = [&[0xFF, 0x90, 0x00][..], case].concat();
        for (bytes, offset) in [(case.as_slice(), 0), (shifted.as_slice(), 3)] {
            for cut in [bytes.len(), offset + 12, offset + 11] {
                let bytes = &bytes[..cut.min(bytes.len())];
                assert_eq!(
                    fields(sot_at(bytes, offset)),
                    fields(reference(bytes, offset)),
                    "{bytes:02X?} at {offset}"
                );
            }
        }
    }
    // The whole `SOT` reads, and a cut one, `Lsot` other than 10, or another
    // marker does not.
    assert_eq!(fields(sot_at(&cases[1], 0)), Some((3, 0x120, 1, 2, 12)));
    assert!(cases[2..].iter().all(|case| sot_at(case, 0).is_none()));
    assert!(sot_at(&whole, usize::MAX - 3).is_none());
    assert!(sot_at(&whole, 13).is_none());
}

/// Fewer than the files of `tests/fixtures/` outside the excluded
/// directories, the ones the published package has.
const PACKAGED_FILES: usize = 250;

/// Every committed codestream, raw or in a JP2 file, and every header seed
/// (`tests/fixtures/` and the fuzz corpora under `fuzz/`), whole and cut
/// short at a few points: the fault-only walk gives the error of the
/// decode's parse of the tile-parts, with `strict` on and off. Under 64 KiB,
/// each `SOT` of the first tile-parts is also changed a byte at a time.
#[test]
fn the_fault_walk_gives_the_tile_parts_parse_error_on_every_fixture() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut dirs = vec![root.join("tests/fixtures"), root.join("fuzz/corpus")];
    let mut files = Vec::new();
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| matches!(e, "j2k" | "j2c" | "jp2" | "jph"))
            {
                files.push(path);
            }
        }
    }
    files.sort();
    // The excluded directories are not in the package, so they add no files
    // there; each is reported once. The fuzz corpus is not in it either.
    let fixtures = root.join("tests/fixtures");
    for dir in crate::skip::EXCLUDED_DIRS {
        crate::skip::excluded_path(dir);
    }
    let packaged = crate::skip::is_excluded_path("conformance/");
    files.retain(|path| {
        path.strip_prefix(&fixtures).map_or(true, |rel| {
            !crate::skip::is_excluded_path(&rel.to_string_lossy().replace('\\', "/"))
        })
    });
    let floor = if packaged { PACKAGED_FILES } else { 300 };
    assert!(files.len() > floor, "{} files", files.len());
    let (mut runs, mut faults) = (0usize, 0usize);
    let mut check = |bytes: &[u8]| {
        crate::fuzz::tile_parts_walks_agree(bytes);
        runs += 1;
        if let Ok(parsed) = parse_header(bytes) {
            faults += usize::from(fault::tile_parts_fault(bytes, &parsed, true).is_some());
        }
    };
    for path in &files {
        let bytes = std::fs::read(path).unwrap();
        check(&bytes);
        let Ok(parsed) = parse_header(&bytes) else {
            continue;
        };
        let start = parsed.sot_offset;
        let rest = bytes.len().saturating_sub(start);
        for cut in [
            1,
            11,
            12,
            13,
            rest / 3,
            rest / 2,
            rest - rest.min(2),
            rest - rest.min(1),
        ] {
            check(&bytes[..(start + cut).min(bytes.len())]);
        }
        if bytes.len() > 1 << 16 {
            continue;
        }
        let mut offsets = Vec::new();
        let mut at = Some(start);
        while let Some(offset) = at.filter(|_| offsets.len() < 4) {
            let Some((sot, _)) = sot_at(&bytes, offset) else {
                break;
            };
            offsets.push(offset);
            at = offset
                .checked_add(sot.psot as usize)
                .filter(|_| sot.psot != 0);
        }
        for offset in offsets {
            for at in offset..(offset + 16).min(bytes.len()) {
                for value in [0x00, 0x01, 0xFF] {
                    let mut changed = bytes.clone();
                    changed[at] = value;
                    check(&changed);
                }
            }
        }
    }
    eprintln!(
        "{} files, {runs} runs, {faults} with a strict fault",
        files.len()
    );
    assert!(faults > 1000, "{faults} of {runs} runs hold a fault");
}

/// A gray 2 x 2 grid of 8 x 8 tiles, no levels, then `parts`.
fn grid_of_four(main_extra: &[u8], parts: &[Vec<u8>], end: &[u8]) -> Vec<u8> {
    let siz = synth::siz_body([16, 16, 0, 0, 8, 8, 0, 0], &[[7, 1, 1]]);
    [
        vec![0xFF, 0x4F],
        seg(0xFF51, &siz),
        seg(0xFF52, &synth::cod_body(1, 0, 0, 0)),
        seg(0xFF5C, &synth::qcd_none_body(2, &[8])),
        main_extra.to_vec(),
        parts.concat(),
        end.to_vec(),
    ]
    .concat()
}

/// A `POC` of `volumes` volumes, each of resolution 0, component 0 and
/// one layer.
fn poc(volumes: usize) -> Vec<u8> {
    seg(0xFF5F, &[0, 0, 0, 1, 1, 1, 0].repeat(volumes))
}

/// Shapes the fixtures reach seldom, each run through the differential
/// above and its error checked, so a shape that stops reaching its branch
/// is seen: restated and differing values in a later tile-part, `POC`
/// volumes joined over the tile-parts past the budget, a tile header at
/// fault behind tiles left out with `strict` off (the full check names a
/// tile by its index, not its place among those found), the two
/// packed-header faults, the `TPsot == TNsot` count correction, and the
/// chain's own faults.
#[test]
fn the_fault_walk_gives_the_tile_parts_parse_error_on_rare_shapes() {
    use synth::tile_part as part;
    let eoc = [0xFF, 0xD9];
    let cod = seg(0xFF52, &synth::cod_body(1, 0, 0, 0));
    let other_cod = seg(0xFF52, &synth::cod_body(2, 0, 0, 0));
    let wavelet_97 = {
        let mut body = synth::cod_body(1, 0, 0, 0);
        *body.last_mut().unwrap() = 0;
        seg(0xFF52, &body)
    };
    let qcd = seg(0xFF5C, &synth::qcd_none_body(2, &[8]));
    let other_qcd = seg(0xFF5C, &synth::qcd_none_body(1, &[8]));
    let coc = seg(0xFF53, &[0, 0, 0, 1, 1, 0, 1]);
    let one_level = seg(0xFF52, &synth::cod_body(1, 1, 0, 0));
    let all = |tile: u16| part(tile, 0, 1, &[], &[]);
    // A last tile-part of tile 3 with `Psot` 0, `extra` in its header and
    // `data` after its `SOD`.
    let last = |extra: &[u8], data: &[u8]| {
        let mut bytes = part(3, 0, 1, extra, data);
        bytes[6..10].fill(0);
        bytes
    };
    // The same, with the input ending inside a `COM` in its header.
    let cut_last = {
        let mut bytes = last(&[0xFF, 0x64, 0, 16, 1, 2, 3], &[]);
        bytes.truncate(bytes.len() - 2);
        bytes
    };
    // A tile-part of tile 3 whose `Psot` runs 100 bytes past the input.
    let past = |extra: &[u8], data: &[u8]| {
        let mut bytes = part(3, 0, 1, extra, data);
        let psot = u32::try_from(bytes.len() + 100).unwrap();
        bytes[6..10].copy_from_slice(&psot.to_be_bytes());
        bytes
    };
    // (name, strict, bytes, the start of the error, or "" for none)
    let cases: Vec<(&str, bool, Vec<u8>, &str)> = vec![
        (
            "an unrecognized marker in a whole header of a cut tile-part",
            false,
            grid_of_four(
                &[],
                &[all(0), all(1), all(2), past(&seg(0xFF7F, &[]), &[1, 2])],
                &[],
            ),
            "Unsupported(\"unrecognized marker 0xFF7F in a tile-part header",
        ),
        (
            "a whole empty COD, then the input ends in a `Psot` 0 header",
            false,
            grid_of_four(
                &[],
                &[all(0), all(1), all(2), {
                    let mut bytes = last(&[0xFF, 0x52, 0, 2, 0xFF, 0x64, 0, 16, 1], &[]);
                    bytes.truncate(bytes.len() - 2);
                    bytes
                }],
                &[],
            ),
            "Marker(\"truncated marker segment\")",
        ),
        (
            "a whole empty COD, then the input ends in a cut tile-part header",
            false,
            grid_of_four(
                &[],
                &[all(0), all(1), all(2), {
                    let mut bytes = past(&[0xFF, 0x52, 0, 2, 0xFF, 0x64, 0, 16, 1], &[]);
                    bytes.truncate(bytes.len() - 2);
                    bytes
                }],
                &[],
            ),
            "Marker(\"truncated marker segment\")",
        ),
        (
            "a cut tile-part header the input ends inside",
            false,
            grid_of_four(
                &[],
                &[all(0), all(1), all(2), {
                    let mut bytes = past(&[0xFF, 0x64, 0, 16, 1, 2, 3], &[]);
                    bytes.truncate(bytes.len() - 2);
                    bytes
                }],
                &[],
            ),
            "",
        ),
        (
            "an unrecognized marker in a whole `Psot` 0 header",
            false,
            grid_of_four(
                &[],
                &[all(0), all(1), all(2), last(&seg(0xFF7F, &[]), &[])],
                &eoc,
            ),
            "Unsupported(\"unrecognized marker 0xFF7F in a tile-part header",
        ),
        (
            "a reserved marker in a whole `Psot` 0 header",
            false,
            grid_of_four(
                &[],
                &[all(0), all(1), all(2), last(&[0xFF, 0x30], &[])],
                &eoc,
            ),
            "Unsupported(\"reserved marker 0xFF30 in a tile-part header",
        ),
        (
            "a `Psot` 0 header segment whose length runs past `SOD`",
            false,
            grid_of_four(
                &[],
                &[
                    all(0),
                    all(1),
                    all(2),
                    last(&[0xFF, 0x64, 0, 4], &[0x12, 0x34]),
                ],
                &eoc,
            ),
            "Codestream(\"expected a marker in a tile-part header, found 0x1234\")",
        ),
        (
            "a `Psot` 0 header the input ends inside",
            false,
            grid_of_four(&[], &[all(0), all(1), all(2), cut_last], &[]),
            "",
        ),
        (
            "restated COD and QCD",
            true,
            grid_of_four(
                &[],
                &[
                    part(0, 0, 2, &cod, &[]),
                    part(0, 1, 2, &[cod.clone(), qcd.clone()].concat(), &[]),
                    all(1),
                    all(2),
                    all(3),
                ],
                &eoc,
            ),
            "",
        ),
        (
            "a later COD that differs from the tile's",
            true,
            grid_of_four(
                &[],
                &[part(0, 0, 2, &cod, &[]), part(0, 1, 2, &other_cod, &[])],
                &eoc,
            ),
            "Codestream(\"a later tile-part of tile 0 carries a `COD`",
        ),
        (
            "a later COD that differs from a first header over 1 KiB, after one that restates it",
            true,
            grid_of_four(
                &[],
                &[
                    part(
                        0,
                        0,
                        3,
                        &[cod.clone(), [0xFF, 0x64, 0, 2].repeat(256)].concat(),
                        &[],
                    ),
                    part(0, 1, 3, &cod, &[]),
                    part(0, 2, 3, &other_cod, &[]),
                ],
                &eoc,
            ),
            "Codestream(\"a later tile-part of tile 0 carries a `COD`",
        ),
        (
            "a later QCD that differs from the main header's",
            false,
            grid_of_four(
                &[],
                &[
                    all(0),
                    part(1, 0, 2, &[], &[]),
                    part(1, 1, 2, &other_qcd, &[]),
                ],
                &eoc,
            ),
            "Codestream(\"a later tile-part of tile 1 carries a `QCD`",
        ),
        (
            "a later COC that differs",
            true,
            grid_of_four(
                &[],
                &[part(2, 0, 2, &other_cod, &[]), part(2, 1, 2, &coc, &[])],
                &eoc,
            ),
            "Codestream(\"a later tile-part of tile 2 carries a `COC`",
        ),
        (
            "POC volumes past the budget over a tile's parts",
            true,
            grid_of_four(
                &[],
                &[part(0, 0, 2, &poc(20), &[]), part(0, 1, 2, &poc(13), &[])],
                &eoc,
            ),
            "Limit(",
        ),
        (
            "later-part POC volumes past the budget with the main header's",
            false,
            grid_of_four(
                &poc(20),
                &[
                    all(1),
                    part(3, 0, 2, &[], &[]),
                    part(3, 1, 2, &poc(13), &[]),
                ],
                &eoc,
            ),
            "Limit(",
        ),
        (
            "a tile header at fault behind tiles left out",
            false,
            grid_of_four(
                &[],
                &[
                    all(1),
                    part(
                        3,
                        0,
                        1,
                        &[wavelet_97.clone(), seg(0xFF5C, &[0x42, 0x48, 0x00])].concat(),
                        &[],
                    ),
                ],
                &eoc,
            ),
            "Unsupported(\"tile 3 codes component 0 with the Irreversible97 wavelet",
        ),
        (
            "the first tile's header at fault",
            true,
            grid_of_four(
                &[],
                &[
                    part(
                        0,
                        0,
                        1,
                        &[wavelet_97.clone(), seg(0xFF5C, &[0x42, 0x48, 0x00])].concat(),
                        &[],
                    ),
                    all(1),
                    all(2),
                    all(3),
                ],
                &eoc,
            ),
            "Unsupported(\"tile 0 codes component 0 with the Irreversible97 wavelet",
        ),
        (
            "PPT under a PPM",
            true,
            grid_of_four(
                &seg(0xFF60, &[0, 0, 0, 0, 1, 0]),
                &[part(0, 0, 1, &seg(0xFF61, &[0, 0]), &[])],
                &eoc,
            ),
            "Codestream(\"a codestream carrying both `PPM` and `PPT`",
        ),
        // A first tile-part header at fault, a `COD` of one level under the
        // main `QCD`'s one step, in a tile-part a `PPM` fault is found in
        // too: the header's fault is found first, as it is read.
        (
            "a tile header at fault beside a PPT under a PPM",
            true,
            grid_of_four(
                &seg(0xFF60, &[0, 0, 0, 0, 1, 0]),
                &[part(
                    0,
                    0,
                    1,
                    &[one_level.clone(), seg(0xFF61, &[0, 0])].concat(),
                    &[],
                )],
                &eoc,
            ),
            "Marker(\"component 0 carries 1 quantization step entries but its 1",
        ),
        (
            "a tile header at fault past the PPM chunks",
            false,
            grid_of_four(
                &seg(0xFF60, &[0, 0, 0, 0, 1, 0]),
                &[all(0), part(1, 0, 1, &one_level, &[])],
                &eoc,
            ),
            "Marker(\"component 0 carries 1 quantization step entries but its 1",
        ),
        (
            "a Part 2 marker in a later tile-part header",
            true,
            grid_of_four(
                &[],
                &[
                    part(0, 0, 2, &[], &[]),
                    part(0, 1, 2, &seg(0xFF75, &[0, 0]), &[]),
                ],
                &eoc,
            ),
            "Unsupported(\"`MCC` (0xFF75) is a JPEG 2000 Part 2 marker",
        ),
        (
            "a reserved marker in a first tile-part header",
            false,
            grid_of_four(&[], &[part(0, 0, 1, &[0xFF, 0x30], &[])], &eoc),
            "Unsupported(\"reserved marker 0xFF30 in a tile-part header",
        ),
        (
            "an unrecognized marker in a first tile-part header",
            true,
            grid_of_four(&[], &[part(0, 0, 1, &seg(0xFF7F, &[0, 0]), &[])], &eoc),
            "Unsupported(\"unrecognized marker 0xFF7F in a tile-part header",
        ),
        (
            "more tile-parts than PPM chunks",
            true,
            grid_of_four(
                &seg(0xFF60, &[0, 0, 0, 0, 1, 0]),
                &[all(0), all(1), all(2), all(3)],
                &eoc,
            ),
            "Codestream(\"`PPM` carries fewer packet-header chunks",
        ),
        (
            "TPsot == TNsot: the counts are one short",
            true,
            grid_of_four(
                &[],
                &[
                    part(0, 0, 1, &[], &[]),
                    all(1),
                    part(0, 1, 1, &[], &[]),
                    part(2, 0, 1, &[], &[]),
                    part(2, 1, 1, &[], &[]),
                    all(3),
                ],
                &eoc,
            ),
            "Codestream(\"tile 1 declares 1 tile-part, 2 with the `TPsot == TNsot` correction, but carries 1; with `strict` off this is reported, not refused\")",
        ),
        (
            "two counts",
            false,
            grid_of_four(
                &[],
                &[part(0, 0, 2, &[], &[]), part(0, 1, 3, &[], &[])],
                &eoc,
            ),
            "Codestream(\"tile 0 declares 3 tile-parts in one `SOT` and 2 in another\")",
        ),
        (
            "a gap in TPsot",
            false,
            grid_of_four(
                &[],
                &[part(0, 0, 0, &[], &[]), part(0, 2, 0, &[], &[])],
                &eoc,
            ),
            "Codestream(\"tile 0 tile-part index is 2, but 1 of its tile-parts",
        ),
        (
            "a tile past the grid",
            false,
            grid_of_four(&[], &[all(4)], &eoc),
            "Codestream(\"tile-part names tile 4, but the grid holds 4 tiles\")",
        ),
        (
            "a missing tile",
            true,
            grid_of_four(&[], &[all(0), all(1), all(3)], &eoc),
            "Codestream(\"the codestream carries no tile-part for tile 2; with `strict` off this is reported, not refused\")",
        ),
        (
            "missing tiles, strict off",
            false,
            grid_of_four(&[], &[all(0), all(3)], &[]),
            "",
        ),
        (
            "junk after a tile-part",
            false,
            grid_of_four(&[], &[all(0)], &[0, 0]),
            "Codestream(\"expected `SOT` or `EOC` after a tile-part, found 0x0000\")",
        ),
        (
            "a bad SOT length",
            false,
            grid_of_four(&[], &[all(0), seg(0xFF90, &[0; 9])], &eoc),
            "Marker(\"`SOT` segment has 1 unexpected trailing byte\")",
        ),
    ];
    for (name, strict, bytes, error) in &cases {
        crate::fuzz::tile_parts_walks_agree(bytes);
        let parsed = parse_header(bytes).expect(name);
        let found = format!("{:?}", fault::tile_parts_fault(bytes, &parsed, *strict));
        if error.is_empty() {
            assert_eq!(found, "None", "{name}");
        } else {
            assert!(
                found.starts_with(&format!("Some({error}")),
                "{name}: {found}"
            );
        }
    }
}

/// The fault walk reads a tile's first tile-part header again at most
/// twice, however many later tile-parts restate its coding values and in
/// whatever order the tiles' tile-parts come: once at the first that
/// restates them, and once more at the first whose header holds other
/// bytes, after which that coding is kept. Here tiles 0 and 1 each have
/// their own `COD` and `QCD`, short or over 1 KiB, and 200 later
/// tile-parts that restate them, interleaved 0, 1, 2, 0, 1, 2, with every
/// later header the same or two headers in turn. Tile 2's later tile-parts
/// restate the main header's, which is not read again, and tile 3 has no
/// restatement. The same holds for the walk kept from call to call on an
/// input fed a byte at a time, where a step stopped by the input's end is
/// taken back and taken again on the next call.
#[test]
fn the_fault_walk_reads_a_first_header_again_at_most_twice_a_tile() {
    use synth::tile_part as part;
    let cod = seg(0xFF52, &synth::cod_body(1, 0, 0, 0));
    let qcd = seg(0xFF5C, &synth::qcd_none_body(2, &[8]));
    let own = [cod.clone(), qcd.clone()].concat();
    // 256 empty `COM`s take the first header over 1 KiB.
    let long = [own.clone(), [0xFF, 0x64, 0, 2].repeat(256)].concat();
    let parts = 201u8;
    for first in [&own, &long] {
        for (turns, rereads) in [(1, 2), (2, 4)] {
            let mut tile_parts = vec![
                part(0, 0, parts, first, &[]),
                part(1, 0, parts, first, &[]),
                part(2, 0, parts, &[], &[]),
                part(3, 0, 1, first, &[]),
            ];
            for at in 1..parts {
                let later = if usize::from(at) % turns == 0 {
                    &own
                } else {
                    &qcd
                };
                for tile in 0..3 {
                    tile_parts.push(part(tile, at, parts, later, &[0]));
                }
            }
            let bytes = grid_of_four(&[], &tile_parts, &[0xFF, 0xD9]);
            let parsed = parse_header(&bytes).expect("the main header");
            let name = format!("{} bytes, {turns} later headers", first.len());
            for strict in [true, false] {
                FIRST_REREADS.with(|reads| reads.set(0));
                assert!(fault::tile_parts_fault(&bytes, &parsed, strict).is_none());
                let found = FIRST_REREADS.with(std::cell::Cell::get);
                assert_eq!(found, rereads, "{name}, {strict}");
            }
            FIRST_REREADS.with(|reads| reads.set(0));
            let mut kept = None;
            for len in parsed.main_header_len()..=bytes.len() {
                let fault = fault::tile_parts_fault_kept(&bytes[..len], &parsed, false, &mut kept);
                assert!(fault.is_none(), "{name}, {len} bytes: {fault:?}");
            }
            let found = FIRST_REREADS.with(std::cell::Cell::get);
            assert_eq!(found, rereads, "{name}, fed a byte at a time");
            crate::fuzz::tile_parts_walks_agree(&bytes);
        }
    }
}

/// A later tile-part's header of the same bytes as one found to restate a
/// tile's coding is taken to restate it only within that tile, and a later
/// header of other bytes is still checked, so each is refused as the
/// decode's parse refuses it, by a walk from the start and by the walk kept
/// from call to call on an input fed a byte at a time.
#[test]
fn the_fault_walk_checks_a_restatement_for_each_tile_and_header() {
    use synth::tile_part as part;
    let qcd = |step| seg(0xFF5C, &synth::qcd_none_body(2, &[step]));
    let error = "Codestream(\"a later tile-part of tile 1 carries a `QCD` that differs from the \
                 one in force";
    let cases = [
        (
            "the same bytes in another tile",
            vec![
                part(0, 0, 3, &qcd(9), &[]),
                part(1, 0, 3, &qcd(10), &[]),
                part(0, 1, 3, &qcd(9), &[0]),
                part(1, 1, 3, &qcd(10), &[0]),
                part(1, 2, 3, &qcd(9), &[0]),
            ],
        ),
        (
            "other bytes in the same tile",
            vec![
                part(0, 0, 3, &qcd(9), &[]),
                part(1, 0, 3, &qcd(10), &[]),
                part(1, 1, 3, &qcd(10), &[0]),
                part(1, 2, 3, &qcd(11), &[0]),
            ],
        ),
        (
            "other bytes after a kept coding",
            vec![
                part(1, 0, 4, &qcd(10), &[]),
                part(1, 1, 4, &qcd(10), &[0]),
                part(1, 2, 4, &[qcd(10), seg(0xFF64, &[0, 1])].concat(), &[0]),
                part(1, 3, 4, &qcd(11), &[0]),
            ],
        ),
        (
            "the first restatement",
            vec![
                part(1, 0, 3, &qcd(10), &[]),
                part(1, 1, 3, &qcd(11), &[0]),
                part(1, 2, 3, &qcd(11), &[0]),
            ],
        ),
    ];
    for (name, tile_parts) in cases {
        let bytes = grid_of_four(&[], &tile_parts, &[0xFF, 0xD9]);
        crate::fuzz::tile_parts_walks_agree(&bytes);
        let parsed = parse_header(&bytes).expect("the main header");
        for strict in [true, false] {
            let found = format!("{:?}", fault::tile_parts_fault(&bytes, &parsed, strict));
            assert!(
                found.starts_with(&format!("Some({error}")),
                "{name}: {found}"
            );
        }
        let mut kept = None;
        let mut last = None;
        for len in parsed.main_header_len()..=bytes.len() {
            let fault = fault::tile_parts_fault_kept(&bytes[..len], &parsed, false, &mut kept);
            let afresh = fault::tile_parts_fault(&bytes[..len], &parsed, false);
            assert_eq!(
                format!("{fault:?}"),
                format!("{afresh:?}"),
                "{name}, {len} bytes"
            );
            last = fault;
        }
        let last = format!("{last:?}");
        assert!(last.starts_with(&format!("Some({error}")), "{name}: {last}");
    }
}

/// A tile-part header with a marker that has no segment, such as the
/// reserved `FF 30`, or a code that is no marker, such as `FF 00`, may set
/// the coding: the step over its header takes no length after it, and
/// leaves the header to the read that refuses it. Read as a length, the
/// `COD` after the code is a step of 65364 bytes, which this tile-part puts
/// on its `SOD`, so the `COD` went unseen.
#[test]
fn a_marker_with_no_segment_in_a_tile_part_header_may_set_the_coding() {
    for code in [0xFF30, 0xFF00] {
        let (part, header) = hidden_cod(code);
        assert!(part, "{code:#06X}");
        assert!(header, "{code:#06X}");
    }
}

/// Whether the first tile-part of a codestream whose tile-part header holds
/// `code`, then a `COD` hidden from a step that reads a length after
/// `code`, may set the coding, and whether its header read is refused.
fn hidden_cod(code: u16) -> (bool, bool) {
    let siz = synth::siz_body([4, 4, 0, 0, 4, 4, 0, 0], &[[7, 1, 1]]);
    let mut bytes = vec![0xFF, 0x4F];
    bytes.extend(seg(marker::SIZ, &siz));
    bytes.extend(seg(marker::COD, &synth::cod_body(1, 0, 4, 0)));
    bytes.extend(seg(marker::QCD, &synth::qcd_none_body(2, &[8])));
    let offset = bytes.len();
    let mut header = be16(code).to_vec();
    header.extend(seg(marker::COD, &synth::cod_body(1, 1, 4, 0)));
    let step = 2 + usize::from(marker::COD);
    header.extend(seg(marker::COM, &vec![0; step - header.len() - 4]));
    assert_eq!(header.len(), step);
    bytes.extend(synth::tile_part(0, 0, 1, &header, &[0]));
    bytes.extend(be16(marker::EOC));
    let parsed = parse_header(&bytes).expect("the main header parses");
    let part = first_part_at(&bytes, &parsed, offset).expect("a first tile-part");
    (part.may_set_coding(), part.header().is_err())
}

/// The walk of the whole main header, from `SOC`, as `parse_main_header`
/// starts it: the segments located and where the walk ended.
fn walk_main_header(bytes: &[u8]) -> Result<(Vec<Segment<'_>>, Result<usize>)> {
    if bytes.len() < 2 && marker::SOC.to_be_bytes().starts_with(bytes) {
        return Err(Error::incomplete("cut before `SOC`"));
    }
    if Cursor::at(bytes, 0).u16().ok() != Some(marker::SOC) {
        return Err(Error::codestream("does not start with the `SOC` marker"));
    }
    let walk = super::walk_main_header(bytes, 2, 0);
    Ok((walk.segments, walk.end))
}

/// The offsets in `codestream` of each main-header marker segment, the
/// first `SOT` included, as far as their lengths can be followed.
fn segment_starts(codestream: &[u8]) -> Vec<usize> {
    let mut starts = vec![2];
    let mut pos = 2;
    while let Some(&[0xFF, code, high, low]) = codestream.get(pos..pos + 4) {
        if code == 0x90 {
            break;
        }
        pos += 2 + usize::from(u16::from_be_bytes([high, low]));
        starts.push(pos);
    }
    starts
}

/// A parse of each prefix of `codestream` that ends at, or just after, a
/// marker segment's start, each going on from where the parse of the one
/// before (every `stride`th) stopped, gives what [`parse_header`] gives on
/// the same prefix: the same error, or the same parsed header, with the
/// `POC`, the overrides and what `CAP` rules out carried over the cuts.
fn check_resumed_parses(name: &str, codestream: &[u8]) {
    let mut points: Vec<usize> = segment_starts(codestream)
        .into_iter()
        .flat_map(|at| [at, at + 1, at + 3])
        .filter(|&at| at <= codestream.len())
        .collect();
    points.push(codestream.len());
    check_resumed_at(name, codestream, points);
}

/// [`check_resumed_parses`] at `points` only.
fn check_resumed_at(name: &str, codestream: &[u8], mut points: Vec<usize>) {
    points.sort_unstable();
    points.dedup();
    for stride in [1, 3] {
        let mut cut = None;
        for &point in points.iter().step_by(stride) {
            let prefix = &codestream[..point];
            let fresh = parse_header(prefix);
            let resumed = parse_header_resumed(prefix, cut.take());
            match (&fresh, resumed) {
                (Ok(fresh), Ok(resumed)) => {
                    assert_eq!(fresh, &resumed, "{name} at {point}, stride {stride}");
                }
                (Err(fresh), Err((resumed, kept, _))) => {
                    assert_eq!(
                        format!("{fresh:?}"),
                        format!("{resumed:?}"),
                        "{name} at {point}, stride {stride}"
                    );
                    cut = kept;
                }
                (fresh, Err((resumed, ..))) => {
                    panic!("{name} at {point}, stride {stride}: {fresh:?}, resumed {resumed:?}")
                }
                (fresh, Ok(resumed)) => {
                    panic!("{name} at {point}, stride {stride}: {fresh:?}, resumed {resumed:?}")
                }
            }
        }
    }
}

/// [`check_resumed_parses`] over every codestream under `tests/fixtures`
/// (in a JP2 file, from its first `jp2c` box), and over main headers whose
/// later segments depend on what the earlier ones set: a `CAP` that rules
/// out an `RGN` after it, a `POC`, `COC`s, `QCC`s and `RGN`s that override
/// the defaults and are restated, `TLM`, `CRG`, `PPM` and `CPF` segments,
/// and a Part 2 marker whose refusal waits for the header to end.
#[test]
fn a_main_header_parse_resumed_over_cuts_is_a_parse_from_the_start() {
    let root = format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR"));
    let mut dirs = vec![std::path::PathBuf::from(root)];
    let mut files = Vec::new();
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| matches!(e, "j2k" | "j2c" | "jp2" | "jph"))
            {
                files.push(path);
            }
        }
    }
    files.sort();
    assert!(files.len() > 100, "{} files", files.len());
    for path in &files {
        let bytes = std::fs::read(path).unwrap();
        let start = if bytes.starts_with(&[0xFF, 0x4F]) {
            0
        } else {
            match bytes.windows(4).position(|kind| kind == b"jp2c") {
                Some(at) => at + 4,
                None => continue,
            }
        };
        let codestream = &bytes[start..];
        // The main header and its first `SOT`, or the first 4 MiB.
        let end = segment_starts(codestream).last().map_or(0, |&at| at + 2);
        let end = end.min(codestream.len()).min(4 << 20);
        check_resumed_parses(&path.display().to_string(), &codestream[..end]);
    }

    let comment = || seg(marker::COM, &[0, 1, b'x']);
    let cap = |ccap15| seg(marker::CAP, &cap15(ccap15));
    let rgn = |component: u8| seg(marker::RGN, &rgn_body(&[component], 0, 4));
    let three = seg(
        marker::SIZ,
        &siz_body(3, &[(7, 1, 1), (7, 1, 1), (7, 1, 1)]),
    );
    let [siz, cod, qcd] = <[Vec<u8>; 3]>::try_from(default_header()).unwrap();
    let coc = |component: u8, levels: u8| {
        seg(marker::COC, &coc_body(&[component], 0, levels, 2, 2, 0, 1))
    };
    let qcc = |component: u8| {
        seg(
            marker::QCC,
            &[&[component][..], &qcd_none(1, &[9; 16])].concat(),
        )
    };
    let ppm = |zppm: u8| seg(marker::PPM, &[zppm, 0, 0, 0, 0]);
    let cases: Vec<(&str, Vec<Vec<u8>>)> = vec![
        (
            "a CAP ruling out a later RGN",
            vec![
                siz.clone(),
                cap(0x0003),
                comment(),
                comment(),
                rgn(0),
                cod.clone(),
                qcd.clone(),
            ],
        ),
        (
            "an RGN before a CAP ruling it out",
            vec![
                siz.clone(),
                rgn(0),
                comment(),
                cod.clone(),
                qcd.clone(),
                cap(0x0003),
            ],
        ),
        (
            "a CAP allowing an RGN",
            vec![
                siz.clone(),
                cap(0x1003),
                comment(),
                rgn(0),
                cod.clone(),
                qcd.clone(),
            ],
        ),
        (
            "a POC",
            vec![
                siz.clone(),
                cod.clone(),
                qcd.clone(),
                seg(marker::POC, &poc_volumes(3)),
                comment(),
                comment(),
            ],
        ),
        (
            "a second POC",
            vec![
                siz.clone(),
                seg(marker::POC, &poc_volumes(1)),
                cod.clone(),
                qcd.clone(),
                comment(),
                seg(marker::POC, &poc_volumes(2)),
            ],
        ),
        (
            "overrides before and after the defaults",
            vec![
                three.clone(),
                coc(1, 3),
                qcc(2),
                rgn(1),
                cod.clone(),
                comment(),
                qcd.clone(),
                coc(2, 1),
                qcc(0),
                rgn(2),
            ],
        ),
        (
            "a COC restated",
            vec![
                three.clone(),
                cod.clone(),
                qcd.clone(),
                coc(1, 3),
                comment(),
                coc(1, 2),
            ],
        ),
        (
            "a QCC restated",
            vec![
                three.clone(),
                cod.clone(),
                qcd.clone(),
                qcc(1),
                comment(),
                qcc(1),
            ],
        ),
        (
            "an RGN restated",
            vec![
                three.clone(),
                cod.clone(),
                qcd.clone(),
                rgn(1),
                comment(),
                rgn(1),
            ],
        ),
        (
            "an override of a component past Csiz",
            vec![
                three.clone(),
                cod.clone(),
                qcd.clone(),
                comment(),
                coc(3, 1),
            ],
        ),
        (
            "TLM, CRG and PPM segments",
            vec![
                siz.clone(),
                cod.clone(),
                seg(marker::TLM, &tlm_body(0x00, &[])),
                qcd.clone(),
                ppm(0),
                seg(marker::TLM, &tlm_body(0x00, &[])),
                ppm(1),
                seg(marker::CRG, &crg_body(&[(0, 0)])),
                ppm(2),
            ],
        ),
        (
            "PPM segments out of order",
            vec![
                siz.clone(),
                cod.clone(),
                qcd.clone(),
                ppm(1),
                comment(),
                ppm(0),
            ],
        ),
        (
            "a duplicate CRG",
            vec![
                siz.clone(),
                cod.clone(),
                qcd.clone(),
                seg(marker::CRG, &crg_body(&[(0, 0)])),
                comment(),
                seg(marker::CRG, &crg_body(&[(0, 0)])),
            ],
        ),
        (
            "a duplicate CAP",
            vec![
                siz.clone(),
                cap(0x1003),
                cod.clone(),
                qcd.clone(),
                comment(),
                cap(0x1003),
            ],
        ),
        (
            "a Part 2 marker, then a fault",
            vec![
                siz.clone(),
                cod.clone(),
                qcd.clone(),
                seg(0xFF74, &[0, 0]),
                comment(),
                siz.clone(),
            ],
        ),
        (
            "a Part 2 marker, then more segments",
            vec![
                siz.clone(),
                cod.clone(),
                seg(0xFF74, &[0, 0]),
                qcd.clone(),
                comment(),
            ],
        ),
        (
            "no QCD",
            vec![siz.clone(), cod.clone(), comment(), comment()],
        ),
        (
            "a duplicate SIZ",
            vec![
                siz.clone(),
                cod.clone(),
                qcd.clone(),
                comment(),
                siz.clone(),
            ],
        ),
    ];
    let with_sot = |segments: &[Vec<u8>]| {
        let mut bytes = codestream(segments);
        // A whole `SOT` after the header, so the parse can end.
        bytes.extend_from_slice(&[0, 10, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
        bytes
    };
    for (name, segments) in cases {
        check_resumed_parses(name, &with_sot(&segments));
    }

    // `TLM` entries of `ST = 0` count the tiles over every `TLM`: two that
    // a cut splits name two tiles of a grid of one.
    let tlm = || seg(marker::TLM, &tlm_body(0x00, &[0, 0]));
    let bytes = with_sot(&[
        siz.clone(),
        tlm(),
        comment(),
        tlm(),
        cod.clone(),
        qcd.clone(),
    ]);
    assert!(matches!(parse_header(&bytes), Err(Error::Marker(_))));
    check_resumed_parses("two TLMs naming two tiles of one", &bytes);

    // The cap on the main header's segments counts those before each cut:
    // one past it, and one under it, cut at a few points through the run.
    for (name, run, over) in [
        ("one segment past the cap", MAX_MAIN_HEADER_SEGMENTS, true),
        (
            "one segment under the cap",
            MAX_MAIN_HEADER_SEGMENTS - 4,
            false,
        ),
    ] {
        let mut segments = vec![siz.clone(), cod.clone(), qcd.clone()];
        segments.push(be16(0xFF30).repeat(run));
        let bytes = with_sot(&segments);
        assert_eq!(parse_header(&bytes).is_err(), over, "{name}");
        // The cap is reached near the end of the run, so the last cuts are
        // around it.
        let mut points: Vec<usize> = (1..=16).map(|part| bytes.len() * part / 17).collect();
        points.extend(bytes.len() - 40..=bytes.len());
        check_resumed_at(name, &bytes, points);
    }
}

/// `EmptyTiles`, which groups the components by their sub-sampling, finds
/// the tiles every one of whose `tile_component_rect`s is empty, and no
/// others, over random grids: offsets, tile sizes and factors small enough
/// that many tiles hold no sample of some or all components.
#[test]
fn empty_tiles_are_the_tiles_whose_every_tile_component_is_empty() {
    let mut state = 817u64;
    let mut next = |below: u32| {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((state >> 33) % u64::from(below)) as u32
    };
    let (mut empty_seen, mut mixed_seen) = (0, 0);
    for _ in 0..4000 {
        let (tile_x_offset, tile_y_offset) = (next(8), next(8));
        let (tile_width, tile_height) = (1 + next(9), 1 + next(9));
        let x_offset = tile_x_offset + next(tile_width);
        let y_offset = tile_y_offset + next(tile_height);
        let components = (0..1 + next(4))
            .map(|_| SizComponent {
                bit_depth: 8,
                signed: false,
                x_sampling: [1, 2, 3, 5, 7, 255][next(6) as usize],
                y_sampling: [1, 2, 3, 4, 9, 255][next(6) as usize],
            })
            .collect();
        let siz = Siz {
            x_size: x_offset + 1 + next(40),
            y_size: y_offset + 1 + next(40),
            x_offset,
            y_offset,
            tile_width,
            tile_height,
            tile_x_offset,
            tile_y_offset,
            components,
        };
        let empty = siz.empty_tiles();
        for tile in 0..siz.num_tiles() {
            let holds: Vec<bool> = (0..siz.components.len())
                .map(|c| !siz.tile_component_rect(tile, c).unwrap().is_empty())
                .collect();
            let none = !holds.contains(&true);
            assert_eq!(empty.holds_no_sample(tile), none, "{siz:?}, tile {tile}");
            empty_seen += usize::from(none);
            mixed_seen += usize::from(holds.contains(&true) && holds.contains(&false));
        }
        assert!(!empty.holds_no_sample(siz.num_tiles()));
    }
    // The grids hold both kinds of tile that matter.
    assert!(
        empty_seen > 1000 && mixed_seen > 1000,
        "{empty_seen} {mixed_seen}"
    );
}
