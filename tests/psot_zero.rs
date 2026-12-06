//! A `Psot = 0` last tile-part, with and without the closing EOC.
//!
//! OpenJPEG 2.5.0 gives a `Psot = 0` tile-part everything up to the last two
//! bytes of the codestream. It does not check that those bytes are FF D9 (it
//! warns). A codestream whose EOC is missing therefore loses two data bytes
//! and fails in tile decoding. Every case here was run through
//! `opj_decompress` 2.5.0; see `tests/fixtures/psot0/README.md`.
//!
//! The `jp2_*.jp2` files wrap these codestreams in JP2 boxes, with boxes after
//! the codestream. When the `jp2c` box's length is right, the codestream ends
//! at the end of the box.

#[path = "support/synth.rs"]
mod synth;
use std::path::PathBuf;

use rust_j2k::{
    DecodeOptions, DecodeReport, Error, IncrementalDecoder, Jp2Metadata, decode, decode_with,
    read_header, read_header_with,
};

/// The payloads of a file's `xml ` boxes, in order.
fn xml_payloads(metadata: &Jp2Metadata) -> Vec<&[u8]> {
    metadata.xml.iter().map(|x| &x.payload[..]).collect()
}

fn dir() -> PathBuf {
    synth::fixtures("psot0")
}

/// The samples of an 8-bit PGM (`P5`) from `opj_decompress`: the last
/// `width * height` bytes.
fn pgm_samples(name: &str) -> Vec<i32> {
    let bytes = std::fs::read(dir().join(name)).unwrap();
    bytes[bytes.len() - 48 * 40..]
        .iter()
        .map(|&b| i32::from(b))
        .collect()
}

fn decode_file(name: &str) -> rust_j2k::Result<rust_j2k::Image> {
    decode(&std::fs::read(dir().join(name)).unwrap())
}

/// Decodes, equal to the OpenJPEG output in `expected`.
fn assert_decodes(name: &str, expected: &str) {
    let image = decode_file(name).unwrap_or_else(|e| panic!("{name}: {e}"));
    assert_eq!(image.components.len(), 1, "{name}");
    assert_eq!(image.components[0].samples, pgm_samples(expected), "{name}");
}

#[test]
fn psot_zero_with_eoc_decodes() {
    assert_decodes("single_psot0_eoc.j2k", "single.expected.pgm");
    assert_decodes("tiled_psot0_eoc.j2k", "tiled.expected.pgm");
    assert_decodes("tileparts_psot0_eoc.j2k", "tileparts.expected.pgm");
}

/// Two junk bytes where the EOC should be: OpenJPEG warns and decodes.
#[test]
fn psot_zero_with_junk_in_place_of_eoc_decodes() {
    assert_decodes("single_psot0_junk_tail.j2k", "single.expected.pgm");
    assert_decodes("tiled_psot0_junk_tail.j2k", "tiled.expected.pgm");
}

/// No EOC: the last two data bytes are taken for it. OpenJPEG fails with
/// "segment too long" while decoding the tile; here the packet walk runs out
/// of data, a typed codestream error.
#[test]
fn psot_zero_without_eoc_fails_in_the_tile() {
    for name in [
        "single_psot0_no_eoc.j2k",
        "single_psot0_no_eoc_trunc100.j2k",
        "tiled_psot0_no_eoc.j2k",
        "tileparts_psot0_no_eoc.j2k",
    ] {
        match decode_file(name) {
            Err(Error::Codestream(m)) => {
                assert!(
                    m.message().contains("overruns the data of tile"),
                    "{name}: {m}"
                );
            }
            other => panic!("{name}: expected a codestream error, got {other:?}"),
        }
    }
}

/// Fewer than two bytes after the tile-part header: OpenJPEG fails with
/// "Tile part length size inconsistent with stream length".
#[test]
fn psot_zero_with_no_room_for_the_tail_is_codestream() {
    assert!(matches!(
        decode_file("single_psot0_one_byte_after_sod.j2k"),
        Err(Error::Codestream(m)) if m.message().contains("fewer than two bytes")
    ));
}

/// Decodes like the OpenJPEG output in `expected`, and `read_header` reports
/// the same metadata as `decode`. Returns the metadata.
fn assert_jp2_decodes(name: &str, expected: &str) -> rust_j2k::Jp2Metadata {
    assert_decodes(name, expected);
    let bytes = std::fs::read(dir().join(name)).unwrap();
    let decoded = decode(&bytes).unwrap().jp2.expect("a JP2 file");
    let header = read_header(&bytes)
        .unwrap_or_else(|e| panic!("{name}: {e}"))
        .jp2
        .expect("a JP2 file");
    assert_eq!(header, decoded, "{name}");
    decoded
}

/// Refused as `Codestream`, for the bytes past the last packet.
fn assert_leftover(name: &str) {
    match decode_file(name) {
        Err(Error::Codestream(m)) => {
            assert!(
                m.message().contains("left after the last packet"),
                "{name}: {m}"
            );
        }
        other => panic!("{name}: expected a codestream error, got {other:?}"),
    }
}

/// A `jp2c` box of the right length, holding a codestream with no EOC, then
/// an `xml ` box. OpenJPEG 2.5.0 reads the tile-part on to the end of the file
/// and decodes; here the codestream ends at the end of the box, which gives
/// the same image. The `xml ` box after it is reported by both calls.
#[test]
fn a_psot_zero_codestream_ends_at_the_end_of_its_box() {
    let metadata = assert_jp2_decodes("jp2_p0noeoc_xml.jp2", "single.expected.pgm");
    assert_eq!(xml_payloads(&metadata), [b"<a>hello</a>"]);
}

/// The same with many tile-parts (the PR #182 shape), then an `xml ` and a
/// `uuid` box.
#[test]
fn a_psot_zero_tile_part_codestream_ends_at_the_end_of_its_box() {
    let metadata = assert_jp2_decodes(
        "jp2_p0noeoc_tileparts_xml_uuid.jp2",
        "tileparts.expected.pgm",
    );
    assert_eq!(xml_payloads(&metadata), [b"<a>hello</a>"]);
    assert_eq!(metadata.uuid.len(), 1);
    assert_eq!(metadata.uuid[0].id, std::array::from_fn(|i| i as u8));
    assert_eq!(&metadata.uuid[0].payload[..], b"payload");
}

/// A `colr` box of two bytes after the box. OpenJPEG never reads it: its walk
/// after the decode starts at the end of the file, where the `Psot = 0`
/// tile-part left its stream. The file decodes.
#[test]
fn a_bad_box_after_a_psot_zero_codestream_box_is_not_read() {
    assert_jp2_decodes("jp2_p0noeoc_badcolr.jp2", "single.expected.pgm");
}

/// A `jp2c` length that ends inside the codestream (`LBox` 108 or 200), or
/// `LBox` 0. The box end is not where the codestream ends, so the tile-part
/// runs to the end of the file and the boxes after it are tile data past the
/// last packet, refused as for a raw codestream. OpenJPEG 2.5.0 decodes each
/// of these, ignoring those bytes (a known difference, `docs/openjpeg-departures.md`).
#[test]
fn a_psot_zero_codestream_box_of_the_wrong_length_is_refused() {
    for name in [
        "jp2_short108_p0eoc_xml.jp2",
        "jp2_p0eoc_short_badcolr.jp2",
        "jp2_t2_last0_short.jp2",
        "jp2_lbox0_p0eoc_xml.jp2",
    ] {
        assert_leftover(name);
    }
}

/// A `jp2c` box that ends inside the main header, at a COM segment whose text
/// reads as a box header for the rest of the codestream. The bytes after the
/// box are a whole box, but the box does not hold the last tile-part's header,
/// so its end is not trusted: the codestream runs to the end of the file and
/// decodes, as in OpenJPEG 2.5.0.
#[test]
fn a_codestream_box_that_ends_before_the_last_tile_part_is_not_trusted() {
    assert_decodes("jp2_p0eoc_cut_in_com.jp2", "single.expected.pgm");
}

/// A right-sized `jp2c`, but the boxes after it do not reach the end of the
/// file (three bytes follow the `xml `). The codestream still ends at the end
/// of the box, and the `xml ` is reported; the three bytes end the walk after
/// it. OpenJPEG 2.5.0 decodes it too.
#[test]
fn a_psot_zero_codestream_box_followed_by_broken_boxes_decodes() {
    let metadata = assert_jp2_decodes("jp2_p0noeoc_xml_junk.jp2", "single.expected.pgm");
    assert_eq!(xml_payloads(&metadata), [b"<a>hello</a>"]);
}

/// A box that ends inside the last tile-part's header (at a COM whose text
/// reads as a box), or inside its tile data (the BYPASS codestream, where the
/// 510 bytes after the box happen to read as boxes). Tier-2 does not reach
/// the box end, so the codestream runs to the end of the file instead, and
/// decodes as in OpenJPEG 2.5.0.
#[test]
fn a_codestream_box_that_ends_inside_the_last_tile_part_reads_to_the_end() {
    assert_decodes("jp2_p0eoc_cut_in_tile_part_com.jp2", "single.expected.pgm");
    assert_decodes("jp2_bypass_short989.jp2", "bypass.expected.pgm");
}

/// The same cut in the tile-part header, with the COM text spelling an
/// `xml `, `uuid` or `rreq` box header. The bytes after the box read as that
/// box, but they are the rest of the codestream: the file decodes as in
/// OpenJPEG 2.5.0, and neither call reports them as metadata.
#[test]
fn codestream_bytes_after_a_short_box_are_not_metadata() {
    for kind in ["xml", "uuid", "rreq"] {
        let name = format!("jp2_p0eoc_cut_in_com_{kind}.jp2");
        let metadata = assert_jp2_decodes(&name, "single.expected.pgm");
        assert!(metadata.xml.is_empty(), "{name}");
        assert!(metadata.uuid.is_empty(), "{name}");
        assert_eq!(metadata.reader_requirements, None, "{name}");
    }
}

/// The signature, `ftyp` and `jp2h` boxes the `jp2_*.jp2` fixtures share.
fn jp2_prefix() -> Vec<u8> {
    let bytes = std::fs::read(dir().join("jp2_p0noeoc_xml.jp2")).unwrap();
    let jp2c = bytes.windows(4).position(|w| w == b"jp2c").unwrap();
    bytes[..jp2c - 4].to_vec()
}

/// Every `jp2c` length over a `Psot = 0` codestream, with `tail` after it.
/// Each file either decodes to the OpenJPEG image or is refused as
/// `Codestream`: a box end that cuts the codestream never yields another
/// image. Returns how many lengths decode.
fn sweep(codestream: &[u8], tail: &[u8], expected: &str) -> usize {
    let prefix = jp2_prefix();
    let want = pgm_samples(expected);
    let mut decoded = 0;
    for cut in 0..=codestream.len() {
        let lbox = u32::try_from(8 + cut).unwrap();
        let bytes = [&prefix[..], &lbox.to_be_bytes(), b"jp2c", codestream, tail].concat();
        match decode(&bytes) {
            Ok(image) => {
                assert_eq!(image.components[0].samples, want, "{expected}, cut {cut}");
                decoded += 1;
            }
            Err(Error::Codestream(_)) => {}
            Err(other) => panic!("{expected}, cut {cut}: {other:?}"),
        }
    }
    decoded
}

/// With an `xml ` box after the codestream, only the box that ends where the
/// codestream does decodes: every shorter box leaves tile data past the last
/// packet. With nothing after a codestream that ends in EOC, every length
/// decodes, to the same image.
#[test]
fn no_codestream_box_length_yields_another_image() {
    let xml = b"\x00\x00\x00\x14xml <a>hello</a>";
    for (name, expected) in [
        ("single_psot0_eoc.j2k", "single.expected.pgm"),
        ("bypass_psot0_eoc.j2k", "bypass.expected.pgm"),
    ] {
        let with_eoc = std::fs::read(dir().join(name)).unwrap();
        let without_eoc = &with_eoc[..with_eoc.len() - 2];
        assert_eq!(
            sweep(without_eoc, xml, expected),
            1,
            "{name}, no EOC, then xml"
        );
        assert_eq!(
            sweep(&with_eoc, &[], expected),
            with_eoc.len() + 1,
            "{name}, EOC, nothing after"
        );
    }
}

/// A raw codestream has no box to end at: an `xml ` box appended to a
/// `Psot = 0` codestream with no EOC is tile data past the last packet.
/// OpenJPEG 2.5.0 warns ("Stream does not end with EOC") and decodes it.
#[test]
fn a_raw_psot_zero_codestream_with_bytes_after_its_packets_is_refused() {
    let mut bytes = std::fs::read(dir().join("single_psot0_no_eoc.j2k")).unwrap();
    bytes.extend_from_slice(b"\x00\x00\x00\x14xml <a>hello</a>");
    match decode(&bytes) {
        Err(Error::Codestream(m)) => {
            assert!(m.message().contains("left after the last packet"), "{m}")
        }
        other => panic!("expected a codestream error, got {other:?}"),
    }
}

/// Codestreams too costly to walk to check where they end: one whose one-byte
/// packet headers each make the walk step over every row of code-blocks of a
/// large precinct (`t2skip` in `scripts/gen-work-bound-fixtures.py`), past
/// the visit bound; one whose precinct is past the geometry bound (`t2bomb`
/// in the generator); two whose RPCL or PCRL sweep checks 64 components at each of 256^2
/// positions for 1148 empty packets (`sweep`), past the visit bound; one CPRL
/// file of 16900 precincts (`cprl_sweep`), past the geometry bound; and two
/// CPRL files whose sweep step comes from different resolutions on each axis
/// (`cprl_steps`): one sweeps 2^23 positions for 512 precincts, the other
/// repeats a sweep in 31 POC volumes, both past the visit bound. Past a bound
/// the walk answers no, so the codestream runs to the end of the file and the
/// bytes after its packets are refused, as on a codestream the check does not
/// apply to. The tall CPRL file's 25 million visits are past the decode's own
/// work bound too, so the decode stops there, at `Limit`, before it reaches
/// those bytes. OpenJPEG 2.5.0 decodes all seven to a flat 128. A POC
/// sequence past the decode's bitmap is in this class too; it is built in
/// `tests/work_bound.rs`
/// (`a_psot_zero_poc_sequence_ends_at_its_box_within_the_decodes_bitmap`).
#[test]
fn a_psot_zero_tile_too_costly_to_walk_reads_to_the_end() {
    for name in [
        "../work_bound/jp2_t2skip_512_20000.jp2",
        "jp2_t2bomb_blocks.jp2",
        "jp2_t2_sweep_cprl.jp2",
        "jp2_t2_sweep_cprl_poc.jp2",
        "jp2_t2_sweep_cprl_tall.jp2",
        "jp2_t2_sweep_pcrl.jp2",
        "jp2_t2_sweep_rpcl.jp2",
    ] {
        let bytes = std::fs::read(dir().join(name)).unwrap();
        let header = read_header(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(header.jp2.is_some_and(|m| m.xml.is_empty()), "{name}");
        if name == "jp2_t2_sweep_cprl_tall.jp2" {
            match decode(&bytes) {
                Err(Error::Limit(m)) => assert!(m.message().contains("work bound"), "{name}: {m}"),
                other => panic!("{name}: expected the work bound, got {other:?}"),
            }
        } else {
            assert_leftover(name);
        }
    }
}

/// One-byte packet headers that name every code-block of the precinct and
/// put the inclusion tree's root past the layer (`t2bomb`): 2^14 code-blocks
/// and 300 layers, and 56 code-blocks and 19000 layers. The walk steps over
/// each precinct at once, so it finishes within its bound, and the
/// codestream ends at its box's end. OpenJPEG 2.5.0 decodes both to a flat
/// 128.
#[test]
fn a_psot_zero_tile_within_its_walk_bound_ends_at_its_box() {
    for (name, width, height) in [
        ("jp2_t2bomb_visits.jp2", 512, 512),
        ("jp2_t2_many_layers.jp2", 32, 28),
    ] {
        let bytes = std::fs::read(dir().join(name)).unwrap();
        let image = decode(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(
            image.components[0].samples,
            vec![128; width * height],
            "{name}"
        );
        assert_eq!(read_header(&bytes).unwrap().jp2, image.jp2, "{name}");
    }
}

/// Every file here that decodes strict decodes the same with `strict` off,
/// with an empty report, and `read_header_with` and
/// `IncrementalDecoder::finish` agree with `decode_with`. The two bytes
/// before the end of a `Psot = 0` tile-part's input are taken for its `EOC`
/// whatever they hold, as OpenJPEG 2.5.0 takes them (it warns "Stream does
/// not end with EOC" and decodes, with or without `-allow-partial`), so they
/// are not reported as a missing `EOC`: not in place of an `EOC`
/// (`*_junk_tail`), and not in a JP2 file whose codestream ends at its
/// `jp2c` box's end (`jp2_p0noeoc_*`, `jp2_t2bomb_visits`).
#[test]
fn a_file_that_decodes_strict_has_an_empty_report_with_strict_off() {
    let mut names: Vec<_> = std::fs::read_dir(dir())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.ends_with(".j2k") || name.ends_with(".jp2"))
        .collect();
    names.sort();
    let mut decoded = Vec::new();
    for name in &names {
        let bytes = std::fs::read(dir().join(name)).unwrap();
        for reduction in [0, 1] {
            let strict = DecodeOptions::default().with_resolution_reduction(reduction);
            let lenient = strict.clone().with_strict(false);
            let Ok(image) = decode_with(&bytes, &strict) else {
                continue;
            };
            let at = format!("{name}, reduction {reduction}");
            assert_eq!(image.report, DecodeReport::default(), "{at}");
            let partial = decode_with(&bytes, &lenient).unwrap_or_else(|e| panic!("{at}: {e}"));
            assert_eq!(partial.report.entries, [], "{at}");
            assert_eq!(partial, image, "{at}");
            for options in [&strict, &lenient] {
                let header =
                    read_header_with(&bytes, options).unwrap_or_else(|e| panic!("{at}: {e}"));
                assert_eq!(header.jp2, image.jp2, "{at}");
                let mut decoder = IncrementalDecoder::new(options.clone()).unwrap();
                decoder.feed(&bytes);
                let finished = decoder.finish().unwrap_or_else(|e| panic!("{at}: {e}"));
                assert_eq!(finished, image, "{at}");
            }
            if reduction == 0 {
                decoded.push(name.as_str());
            }
        }
    }
    // The files the two decodes disagreed on (#825).
    for name in [
        "jp2_p0noeoc_badcolr.jp2",
        "jp2_p0noeoc_tileparts_xml_uuid.jp2",
        "jp2_p0noeoc_xml.jp2",
        "jp2_p0noeoc_xml_junk.jp2",
        "jp2_t2_many_layers.jp2",
        "jp2_t2bomb_visits.jp2",
        "single_psot0_junk_tail.j2k",
        "tiled_psot0_junk_tail.j2k",
    ] {
        assert!(decoded.contains(&name), "{name} decodes strict");
    }
}
