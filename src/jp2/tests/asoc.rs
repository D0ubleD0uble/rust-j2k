//! The association box (`asoc`, ISO/IEC 15444-2 M.11.3) and the `xml `
//! boxes inside it, with their label paths (`Jp2Metadata::asoc_xml`), and the
//! GeoJP2 `uuid` box. OpenJPEG skips both, so the samples never change; the
//! expected metadata is read off the bytes built here. The GDAL files under
//! `tests/fixtures/jp2_real` are checked against a box dump in
//! `tests/jp2_real.rs`.

use super::*;
use crate::{AsocXml, IncrementalDecoder, LabeledXml, Payload};

use super::super::asoc::{MAX_DEPTH, MAX_ENTRIES};

/// A label too long to be held in a payload itself.
const LONG: &[u8] = b"a label of over 15 bytes";

fn asoc(children: &[Vec<u8>]) -> Vec<u8> {
    bx(b"asoc", &children.concat())
}

fn lbl(text: &[u8]) -> Vec<u8> {
    bx(b"lbl ", text)
}

fn xml(text: &[u8]) -> Vec<u8> {
    bx(b"xml ", text)
}

/// The metadata `decode` and `read_header` both report for `bytes`, after
/// checking they agree and the samples are the bare codestream's: nothing
/// in an `asoc` fails a decode.
#[track_caller]
fn metadata_of(bytes: &[u8]) -> Jp2Metadata {
    assert_decodes_like_raw(bytes);
    let metadata = decode(bytes).unwrap().jp2.unwrap();
    assert_eq!(read_header(bytes).unwrap().jp2.as_ref(), Some(&metadata));
    metadata
}

/// Each entry as its labels and payload, as byte vectors.
fn entries(asoc_xml: &AsocXml) -> Vec<(Vec<Vec<u8>>, Vec<u8>)> {
    asoc_xml
        .entries
        .iter()
        .map(|entry| {
            let labels = entry.labels.iter().map(|label| label.to_vec()).collect();
            (labels, entry.payload.to_vec())
        })
        .collect()
}

fn entry(labels: &[&[u8]], payload: &[u8]) -> (Vec<Vec<u8>>, Vec<u8>) {
    (
        labels.iter().map(|label| label.to_vec()).collect(),
        payload.to_vec(),
    )
}

/// A GMLJP2 tree as GDAL and Kakadu write it, and the ways an `asoc` can
/// differ from it: only a `lbl ` that opens an `asoc` labels it, an `asoc`
/// without one adds no label, an `xml ` that opens an `asoc` is reported like
/// any other, other boxes are skipped, and the `asoc` boxes after the
/// codestream and with a 64-bit length are read too. The entries are in file
/// order, depth first.
#[test]
fn xml_inside_asoc_boxes_is_reported_with_its_label_path() {
    let gml = asoc(&[
        lbl(b"gml.data\0"),
        asoc(&[lbl(b"gml.root-instance\0"), xml(b"<gml/>")]),
        xml(b"<beside/>"),
    ]);
    let bytes = file(&[
        jp2_ftyp(),
        good_jp2h(),
        gml,
        // A `lbl ` that does not open its `asoc` is not a label.
        asoc(&[
            bx(b"nlst", &[0, 0, 0, 1]),
            lbl(b"second"),
            xml(b"<numbered/>"),
        ]),
        // An `asoc` without a label inside a labeled one.
        asoc(&[lbl(LONG), asoc(&[xml(b"<first/>"), xml(b"<b/>")])]),
        xl_box(b"asoc", &[lbl(b"xl"), xml(b"<xl/>")].concat()),
        xml(b"<top/>"),
        jp2c(),
        asoc(&[lbl(b"after"), xml(b"<after/>")]),
    ]);
    let metadata = metadata_of(&bytes);
    assert_eq!(
        entries(&metadata.asoc_xml),
        [
            entry(&[b"gml.data\0", b"gml.root-instance\0"], b"<gml/>"),
            entry(&[b"gml.data\0"], b"<beside/>"),
            entry(&[], b"<numbered/>"),
            entry(&[LONG], b"<first/>"),
            entry(&[LONG], b"<b/>"),
            entry(&[b"xl"], b"<xl/>"),
            entry(&[b"after"], b"<after/>"),
        ]
    );
    assert_eq!(metadata.asoc_xml.left_out, 0);
    // The top-level `xml ` boxes are where they were.
    assert_eq!(xml_payloads(&metadata), [&b"<top/>"[..]]);
    // A label is copied once, and shared by the entries it labels (one of
    // over 15 bytes is not held in the payload itself).
    let (first, second) = (&metadata.asoc_xml.entries[3], &metadata.asoc_xml.entries[4]);
    assert_eq!(first.labels[0].as_ptr(), second.labels[0].as_ptr());
}

/// A file without `asoc` boxes reports none.
#[test]
fn a_file_without_asoc_boxes_reports_none() {
    let metadata = metadata_of(&minimal());
    assert_eq!(metadata.asoc_xml, AsocXml::default());
}

/// A chain of `asoc` boxes, each labeled with its depth and holding an
/// `xml `, `depth` deep.
fn chain(depth: usize) -> Vec<u8> {
    (1..=depth).rev().fold(Vec::new(), |inner, d| {
        let label = format!("d{d}");
        let mut children = vec![lbl(label.as_bytes()), xml(label.as_bytes())];
        if !inner.is_empty() {
            children.push(inner);
        }
        asoc(&children)
    })
}

/// An `asoc` nested [`MAX_DEPTH`] deep is read; one deeper is left out and
/// counted, with what is inside it, and the decode goes on.
#[test]
fn an_asoc_nested_too_deep_is_left_out_and_counted() {
    assert_eq!(MAX_DEPTH, 8);
    let labels: Vec<Vec<u8>> = (1..=MAX_DEPTH).map(|d| format!("d{d}").into()).collect();
    let want: Vec<_> = (1..=MAX_DEPTH)
        .map(|d| (labels[..d].to_vec(), labels[d - 1].clone()))
        .collect();

    let at_bound = metadata_of(&file(&[jp2_ftyp(), good_jp2h(), chain(MAX_DEPTH), jp2c()]));
    assert_eq!(entries(&at_bound.asoc_xml), want);
    assert_eq!(at_bound.asoc_xml.left_out, 0);

    // Deeper, before and after the codestream: the ninth `asoc` of each is
    // one box left out, and the tenth inside it is not counted.
    let deep = chain(MAX_DEPTH + 2);
    let past = metadata_of(&file(&[
        jp2_ftyp(),
        good_jp2h(),
        deep.clone(),
        jp2c(),
        deep,
    ]));
    assert_eq!(entries(&past.asoc_xml), [want.clone(), want].concat());
    assert_eq!(past.asoc_xml.left_out, 2);
}

/// A child that does not fit its `asoc` ends the read of that `asoc`: the
/// boxes before it are kept, it is counted, and the decode goes on, as
/// OpenJPEG never reads the box.
#[test]
fn an_asoc_with_a_child_that_does_not_fit_keeps_what_comes_before_it() {
    let shapes = [
        ("overruns", header_only(100, b"xml ")),
        ("3 bytes over", vec![0, 0, 0]),
        ("length 0", header_only(0, b"xml ")),
        ("length 4", header_only(4, b"xml ")),
    ];
    for (name, bad) in shapes {
        let bytes = file(&[
            jp2_ftyp(),
            good_jp2h(),
            asoc(&[lbl(b"l"), xml(b"<kept/>"), bad.clone(), xml(b"<lost/>")]),
            asoc(&[lbl(b"next"), xml(b"<next/>")]),
            jp2c(),
        ]);
        let metadata = metadata_of(&bytes);
        assert_eq!(
            entries(&metadata.asoc_xml),
            [entry(&[b"l"], b"<kept/>"), entry(&[b"next"], b"<next/>")],
            "{name}"
        );
        assert_eq!(metadata.asoc_xml.left_out, 1, "{name}");
    }
}

/// Only the first [`MAX_ENTRIES`] `xml ` boxes inside the `asoc` boxes are
/// kept, counted over the boxes before and after the codestream; each one
/// past them is counted, and the decode goes on.
#[test]
fn xml_boxes_past_the_entry_bound_are_left_out_and_counted() {
    assert_eq!(MAX_ENTRIES, 4096);
    let before = MAX_ENTRIES - 10;
    let after = 13;
    let children = |n: usize| {
        let mut children = vec![lbl(b"many")];
        children.extend((0..n).map(|i| xml(&(i as u32).to_be_bytes())));
        children.concat()
    };
    let bytes = file(&[
        jp2_ftyp(),
        good_jp2h(),
        bx(b"asoc", &children(before)),
        jp2c(),
        bx(b"asoc", &children(after)),
    ]);
    let metadata = metadata_of(&bytes);
    let got = &metadata.asoc_xml;
    assert_eq!(got.entries.len(), MAX_ENTRIES);
    assert_eq!(got.left_out, before + after - MAX_ENTRIES);
    let last = got.entries.last().unwrap();
    assert_eq!(last.payload, 9u32.to_be_bytes());
    assert_eq!(last.labels, [Payload::copy_of(b"many")]);
}

/// An `asoc` of length 0, the last box of the file after the codestream,
/// runs to the end of the input, so its contents change as a stream grows.
/// It is not read and is counted as one box left out, the same by every
/// read: `decode`, `read_header`, and the incremental decoder's `header` on
/// each prefix that holds its type and `finish`.
#[test]
fn a_last_asoc_of_length_0_is_counted_not_read() {
    let before = file(&[
        jp2_ftyp(),
        good_jp2h(),
        asoc(&[lbl(b"before"), xml(b"<before/>")]),
        jp2c(),
    ]);
    let open = open_box(b"asoc", &[lbl(b"open"), xml(b"<open/>")].concat());
    let bytes = [before.clone(), open.clone()].concat();
    let metadata = metadata_of(&bytes);
    assert_eq!(
        entries(&metadata.asoc_xml),
        [entry(&[b"before"], b"<before/>")]
    );
    assert_eq!(metadata.asoc_xml.left_out, 1);

    let mut decoder = IncrementalDecoder::new(DecodeOptions::default()).unwrap();
    decoder.feed(&before);
    for &byte in &open {
        decoder.feed(&[byte]);
        let header = decoder.header().unwrap().unwrap();
        let held = header.jp2.unwrap().asoc_xml;
        let typed = decoder.bytes_fed() >= before.len() + 8;
        assert_eq!(held.entries, metadata.asoc_xml.entries);
        assert_eq!(held.left_out, usize::from(typed), "{}", decoder.bytes_fed());
    }
    assert_eq!(decoder.finish().unwrap().jp2, Some(metadata));
}

/// Labels and payloads are reported byte for byte: a label's terminating NUL
/// stays, and neither is checked as text.
#[test]
fn labels_and_payloads_are_verbatim() {
    let label = [&[0xFF, 0x00, b'x'][..], &[b'L'; 100], b"\0"].concat();
    let payload = [&[0xFE][..], &[b'p'; 5000]].concat();
    let bytes = file(&[
        jp2_ftyp(),
        good_jp2h(),
        asoc(&[lbl(&label), xml(&payload), xml(b"")]),
        jp2c(),
    ]);
    let metadata = metadata_of(&bytes);
    assert_eq!(
        entries(&metadata.asoc_xml),
        [entry(&[&label[..]], &payload), entry(&[&label[..]], b""),]
    );
    let first: &LabeledXml = &metadata.asoc_xml.entries[0];
    assert_eq!(first.labels.len(), 1);
}

/// A `uuid` box is GeoJP2 when its identifier is GeoJP2's, whatever its
/// payload; any other identifier, even one byte off, is not.
#[test]
fn a_uuid_box_is_geojp2_by_its_identifier() {
    let mut off_by_one = UuidBox::GEOJP2;
    off_by_one[15] ^= 1;
    let bytes = file(&[
        jp2_ftyp(),
        good_jp2h(),
        bx(b"uuid", &[&UuidBox::GEOJP2[..], b"II*\0"].concat()),
        bx(b"uuid", &off_by_one),
        jp2c(),
        bx(b"uuid", &UuidBox::GEOJP2),
    ]);
    let metadata = metadata_of(&bytes);
    let geojp2: Vec<bool> = metadata.uuid.iter().map(UuidBox::is_geojp2).collect();
    assert_eq!(geojp2, [true, false, true]);
    assert_eq!(
        UuidBox::GEOJP2,
        [
            0xB1, 0x4B, 0xF8, 0xBD, 0x08, 0x3D, 0x4B, 0x43, 0xA5, 0xAE, 0x8C, 0xD7, 0xD5, 0xA6,
            0xCE, 0x03
        ]
    );
}
