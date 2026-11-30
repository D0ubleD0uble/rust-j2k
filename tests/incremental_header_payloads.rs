//! The box bytes `IncrementalDecoder::header` reports (`rust_j2k::Payload`).
//!
//! - A last box of length 0 after the codestream runs to the end of the
//!   bytes fed, so its contents can still change: `header` leaves it out,
//!   and `finish` and `read_header_with` on the same bytes report it whole.
//! - A whole box is copied once: each later call shares the bytes the first
//!   copied, and so does a call on more bytes. The ICC profile shares the
//!   bytes of its `colr` box's payload, and a later call shares the `colr`
//!   list itself.
//! - Fed in pieces of 1 to 13 bytes, each call gives what a new decoder
//!   gives on the same bytes, payload bytes included, and what the
//!   two-sided oracle allows (`tests/support/header_oracle.rs`).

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

use inconsistent::checked;
use rust_j2k::{
    ColorSpace, DecodeOptions, Header, IncrementalDecoder, Jp2Metadata, MetadataList,
    read_header_with,
};

/// A codestream of one 4 x 4 tile of one 8-bit component, no levels, and
/// an empty packet.
fn codestream() -> Vec<u8> {
    let siz = synth::siz_body([4, 4, 0, 0, 4, 4, 0, 0], &[[7, 1, 1]]);
    let mut bytes = vec![0xFF, 0x4F];
    bytes.extend(synth::seg(0xFF51, &siz));
    bytes.extend(synth::seg(0xFF52, &synth::cod_body(1, 0, 0, 0)));
    bytes.extend(synth::seg(0xFF5C, &synth::qcd_none_body(2, &[8])));
    bytes.extend(synth::tile_part(0, 0, 1, &[], &[0]));
    bytes.extend([0xFF, 0xD9]);
    bytes
}

/// An ICC profile of `len` bytes that names the gray color space.
fn profile(len: usize) -> Vec<u8> {
    let mut profile: Vec<u8> = (0..len).map(|i| i as u8).collect();
    profile[16..20].copy_from_slice(b"GRAY");
    profile
}

/// A well-formed `uinf` of one UUID and the URL `location`.
fn uinf(location: &[u8]) -> Vec<u8> {
    let ulst = synth::bx(b"ulst", &[&[0, 1][..], &[0x42; 16]].concat());
    let url = synth::bx(b"url ", &[&[0, 0, 0, 0][..], location].concat());
    synth::bx(b"uinf", &[ulst, url].concat())
}

/// A well-formed `rreq` of one standard feature and masks of one byte.
fn rreq_payload() -> Vec<u8> {
    vec![1, 0x80, 0x80, 0, 1, 0, 5, 0x80, 0, 0]
}

/// One box of each type the metadata reports, holding `tag`: `xml `,
/// `uuid`, `jp2i` and `uinf`.
fn reported(tag: &[u8]) -> Vec<Vec<u8>> {
    vec![
        synth::bx(b"xml ", &[b"<x>", tag, b"</x>"].concat()),
        synth::bx(b"uuid", &[&[7; 16][..], tag].concat()),
        synth::bx(b"jp2i", tag),
        uinf(&[tag, b"\0"].concat()),
    ]
}

/// A gray JP2 file with an ICC profile of `icc` bytes, the `before` boxes
/// before the codestream and the `after` ones after it, then a last box of
/// length 0 of type `kind` holding `payload`, if any.
fn file(
    icc: usize,
    before: &[Vec<u8>],
    after: &[Vec<u8>],
    open: Option<(&[u8; 4], &[u8])>,
) -> Vec<u8> {
    let codestream = codestream();
    let colr = synth::bx(b"colr", &synth::colr_icc(&profile(icc)));
    let mut bytes = synth::jp2_file(
        &[synth::ihdr_for(&codestream), colr],
        before,
        &codestream,
        after,
    );
    if let Some((kind, payload)) = open {
        bytes.extend([0, 0, 0, 0]);
        bytes.extend(kind);
        bytes.extend(payload);
    }
    bytes
}

/// Every payload the metadata reports, as bytes, list by list.
fn payloads(jp2: &Jp2Metadata) -> Vec<Vec<Vec<u8>>> {
    let icc = match &jp2.color {
        ColorSpace::RestrictedIcc(profile) => vec![profile.to_vec()],
        _ => Vec::new(),
    };
    vec![
        icc,
        jp2.color_specifications
            .iter()
            .map(|c| c.payload.to_vec())
            .collect(),
        jp2.xml.iter().map(|x| x.payload.to_vec()).collect(),
        jp2.uuid.iter().map(|u| u.payload.to_vec()).collect(),
        jp2.ipr.iter().map(|b| b.payload.to_vec()).collect(),
        jp2.uuid_info.iter().map(|u| u.location.to_vec()).collect(),
    ]
}

/// Where each payload's bytes are, list by list as [`payloads`] has them.
fn addresses(jp2: &Jp2Metadata) -> Vec<Vec<*const u8>> {
    let icc = match &jp2.color {
        ColorSpace::RestrictedIcc(profile) => vec![profile.as_ptr()],
        _ => Vec::new(),
    };
    vec![
        icc,
        jp2.color_specifications
            .iter()
            .map(|c| c.payload.as_ptr())
            .collect(),
        jp2.xml.iter().map(|x| x.payload.as_ptr()).collect(),
        jp2.uuid.iter().map(|u| u.payload.as_ptr()).collect(),
        jp2.ipr.iter().map(|b| b.payload.as_ptr()).collect(),
        jp2.uuid_info.iter().map(|u| u.location.as_ptr()).collect(),
    ]
}

fn header_of(decoder: &IncrementalDecoder) -> Header {
    decoder.header().expect("a header").expect("a header")
}

/// `header` leaves out a last box of length 0 after the codestream of each
/// type the metadata reports; `finish` and `read_header_with` on the same
/// bytes report it whole, after the whole boxes of its type.
#[test]
fn header_leaves_out_a_last_box_of_length_0_that_finish_and_read_header_with_report() {
    let tail: &[u8] = b"the open box, 0123456789";
    let rreq = rreq_payload();
    let uinf_payload = uinf(b"https://example.com/\0")[8..].to_vec();
    let open: [(&[u8; 4], &[u8]); 5] = [
        (b"xml ", tail),
        (b"uuid", &[&[9; 16][..], tail].concat()),
        (b"jp2i", tail),
        (b"uinf", &uinf_payload),
        (b"rreq", &rreq),
    ];
    for (kind, payload) in open {
        let what = String::from_utf8_lossy(kind);
        let bytes = file(
            64,
            &reported(b"before"),
            &reported(b"after"),
            Some((kind, payload)),
        );
        let mut decoder = IncrementalDecoder::new(DecodeOptions::default()).unwrap();
        decoder.feed(&bytes);
        let got = header_of(&decoder).jp2.unwrap();
        let whole = read_header_with(&bytes, &DecodeOptions::default().with_strict(false))
            .unwrap()
            .jp2
            .unwrap();
        let finished = decoder.finish().unwrap().jp2.unwrap();
        assert_eq!(finished, whole, "{what}: finish and read_header_with");
        assert_eq!(
            read_header_with(&bytes, &DecodeOptions::default())
                .unwrap()
                .jp2
                .unwrap(),
            whole,
            "{what}: strict"
        );
        // The whole read has the box; `header` has the rest, the same.
        let text = format!("{whole:?}");
        let want = match kind {
            b"xml " => {
                assert_eq!(whole.xml.len(), 3, "{what}");
                assert_eq!(&whole.xml[2].payload[..], tail, "{what}");
                without_last(&text, "xml", "uuid", &whole.xml)
            }
            b"uuid" => {
                assert_eq!(whole.uuid.len(), 3, "{what}");
                let open = &whole.uuid[2];
                assert_eq!((open.id, &open.payload[..]), ([9; 16], tail), "{what}");
                without_last(&text, "uuid", "ipr", &whole.uuid)
            }
            b"jp2i" => {
                assert_eq!(whole.ipr.len(), 3, "{what}");
                assert_eq!(&whole.ipr[2].payload[..], tail, "{what}");
                without_last(&text, "ipr", "uuid_info", &whole.ipr)
            }
            b"uinf" => {
                assert_eq!(whole.uuid_info.len(), 3, "{what}");
                let open = &whole.uuid_info[2];
                assert_eq!(open.location_str(), Some("https://example.com/"), "{what}");
                without_last(&text, "uuid_info", "image_header", &whole.uuid_info)
            }
            _ => {
                let rreq = format!("reader_requirements: {:?}", whole.reader_requirements);
                assert!(whole.reader_requirements.is_some(), "{what}");
                text.replacen(&rreq, "reader_requirements: None", 1)
            }
        };
        assert_ne!(want, text, "{what}");
        assert_eq!(format!("{got:?}"), want, "{what}: header");
        // The oracle takes the box out the same way.
        header_oracle::check(
            &Ok(Some(header_of(&decoder))),
            &bytes,
            &DecodeOptions::default(),
            &what,
        );
    }
}

/// The `Debug` text `text` of metadata, with the last entry of its list
/// `name`, `list`, left out. The list's text is a slice's.
fn without_last<T: core::fmt::Debug + Clone>(
    text: &str,
    name: &str,
    next: &str,
    list: &MetadataList<T>,
) -> String {
    let all = list.to_vec();
    let from = format!(", {name}: {all:?}, {next}: ");
    assert!(text.contains(&from), "{name} in {text}");
    let shorter = &all[..all.len() - 1];
    text.replacen(&from, &format!(", {name}: {shorter:?}, {next}: "), 1)
}

/// Each whole box is copied once: a second call, and a call on more bytes,
/// share the bytes the first call copied, for the payloads over 15 bytes,
/// which are not held in their entries. The ICC profile shares its
/// `colr` box's payload, in `header` and in `read_header_with`.
#[test]
fn header_shares_the_payloads_of_whole_boxes_across_calls() {
    // Each payload is over 15 bytes, so it is not held in the entry.
    let bytes = file(
        300,
        &reported(b"before the codestream"),
        &reported(b"after the codestream"),
        None,
    );
    let more = [
        reported(b"later, after the codestream").concat(),
        synth::bx(b"xml ", b"<last>and longer</last>"),
    ]
    .concat();
    let mut decoder = IncrementalDecoder::new(DecodeOptions::default()).unwrap();
    decoder.feed(&bytes);
    let first = header_of(&decoder).jp2.unwrap();
    let again = header_of(&decoder).jp2.unwrap();
    let lens: Vec<usize> = addresses(&first).iter().map(Vec::len).collect();
    assert_eq!(lens, [1, 1, 2, 2, 2, 2]);
    assert_eq!(addresses(&again), addresses(&first));
    // More boxes after the codestream: the boxes before keep their bytes.
    decoder.feed(&more);
    let longer = header_of(&decoder).jp2.unwrap();
    let lens: Vec<usize> = addresses(&longer).iter().map(Vec::len).collect();
    assert_eq!(lens, [1, 1, 4, 3, 3, 3]);
    for (list, (longer, first)) in addresses(&longer).iter().zip(addresses(&first)).enumerate() {
        assert_eq!(longer[..first.len()], first, "list {list}");
    }
    assert_eq!(
        addresses(&header_of(&decoder).jp2.unwrap()),
        addresses(&longer)
    );
    for jp2 in [
        &first,
        &read_header_with(&bytes, &DecodeOptions::default())
            .unwrap()
            .jp2
            .unwrap(),
    ] {
        let ColorSpace::RestrictedIcc(icc) = &jp2.color else {
            panic!("{:?}", jp2.color);
        };
        assert_eq!(icc.as_ptr(), jp2.color_specifications[0].payload.as_ptr());
        assert_eq!(icc.len(), 300);
    }
}

/// A call with no new `colr` shares the `colr` list of the last call: every
/// entry is where it was, across full blocks and the tail, while the boxes
/// after the codestream grow. The ICC profile shares the first entry's
/// payload in each header.
#[test]
fn header_shares_the_colr_list_across_calls() {
    let codestream = codestream();
    let mut children = vec![
        synth::ihdr_for(&codestream),
        synth::bx(b"colr", &synth::colr_icc(&profile(300))),
    ];
    // Two full blocks of 64 entries and a tail of 2.
    children.extend((0..129).map(|_| synth::bx(b"colr", &synth::colr_enum(17))));
    let bytes = synth::jp2_file(&children, &[], &codestream, &reported(b"a"));
    let mut decoder = IncrementalDecoder::new(DecodeOptions::default()).unwrap();
    decoder.feed(&bytes);
    let first = header_of(&decoder).jp2.unwrap();
    let again = header_of(&decoder).jp2.unwrap();
    decoder.feed(&reported(b"b").concat());
    let longer = header_of(&decoder).jp2.unwrap();
    assert_eq!(longer.xml.len(), 2);
    let entries = |jp2: &Jp2Metadata| -> Vec<*const rust_j2k::ColorSpecification> {
        jp2.color_specifications
            .iter()
            .map(core::ptr::from_ref)
            .collect()
    };
    assert_eq!(entries(&first).len(), 130);
    assert_eq!(entries(&again), entries(&first));
    assert_eq!(entries(&longer), entries(&first));
    for jp2 in [&first, &again, &longer] {
        let ColorSpace::RestrictedIcc(icc) = &jp2.color else {
            panic!("{:?}", jp2.color);
        };
        assert_eq!(icc.as_ptr(), jp2.color_specifications[0].payload.as_ptr());
        assert_eq!(jp2.color_specifications[129].payload, [0, 0, 0, 17]);
    }
    assert_eq!(longer.color_specifications, first.color_specifications);
}

/// Fed in pieces of 1 to 13 bytes, each call gives what a new decoder gives
/// on the same bytes, the bytes of every payload included, and what the
/// oracle allows, as the boxes before the codestream, the whole ones after
/// it and a last one of length 0 come in.
#[test]
fn header_calls_on_reported_boxes_give_what_a_new_decoder_gives() {
    let rreq = synth::bx(b"rreq", &rreq_payload());
    let before = [reported(b"b"), vec![rreq]].concat();
    let bytes = file(
        40,
        &before,
        &reported(b"after"),
        Some((b"xml ", b"<open>...</open>")),
    );
    let options = DecodeOptions::default();
    let mut given = 0;
    for piece in 1..=13 {
        let mut decoder = IncrementalDecoder::new(options.clone()).unwrap();
        let mut fed = 0;
        while fed < bytes.len() {
            let next = (fed + piece).min(bytes.len());
            decoder.feed(&bytes[fed..next]);
            fed = next;
            let at = format!("pieces of {piece}, at {fed} of {}", bytes.len());
            let got = checked(decoder.header());
            let mut fresh = IncrementalDecoder::new(options.clone()).unwrap();
            fresh.feed(&bytes[..fed]);
            let want = checked(fresh.header());
            assert_eq!(format!("{got:?}"), format!("{want:?}"), "{at}");
            if let (Ok(Some(got)), Ok(Some(want))) = (&got, &want) {
                let (got, want) = (got.jp2.as_ref().unwrap(), want.jp2.as_ref().unwrap());
                assert_eq!(payloads(got), payloads(want), "{at}: payload bytes");
                given += 1;
            }
            header_oracle::check(&got, &bytes[..fed], &options, &at);
        }
    }
    assert!(given > 100, "{given}");
}

/// An `rreq` payload with masks of `ml` bytes and `count` standard and
/// vendor features each.
fn rreq_of(ml: u8, count: u16) -> Vec<u8> {
    let mask = vec![0x5A; usize::from(ml)];
    let mut out = vec![ml];
    out.extend([&mask[..], &mask[..]].concat());
    out.extend(count.to_be_bytes());
    for feature in 0..count {
        out.extend(feature.to_be_bytes());
        out.extend(&mask);
    }
    out.extend(count.to_be_bytes());
    for feature in 0..count {
        out.extend([feature as u8; 16]);
        out.extend(&mask);
    }
    out
}

/// The first `rreq` is read once: a later call, and a call on more bytes,
/// share its masks and its features' entries, before the codestream and
/// after it, with masks held in the payload (`ML` 1) and in a shared
/// allocation (`ML` 16), over more than one block of features.
#[test]
fn header_shares_the_rreq_across_calls() {
    for (ml, after) in [(1, false), (16, false), (16, true)] {
        let at = format!("ML {ml}, after the codestream: {after}");
        let rreq = vec![synth::bx(b"rreq", &rreq_of(ml, 70))];
        let (before, after) = if after {
            (Vec::new(), rreq)
        } else {
            (rreq, Vec::new())
        };
        let bytes = file(40, &before, &after, None);
        let mut decoder = IncrementalDecoder::new(DecodeOptions::default()).unwrap();
        decoder.feed(&bytes);
        let first = header_of(&decoder).jp2.unwrap();
        let again = header_of(&decoder).jp2.unwrap();
        decoder.feed(&reported(b"more").concat());
        let longer = header_of(&decoder).jp2.unwrap();
        assert_eq!(longer.xml.len(), 1, "{at}");
        let addresses = |jp2: &Jp2Metadata| {
            let rreq = jp2.reader_requirements.as_ref().expect("an rreq");
            let mut out: Vec<*const u8> = vec![
                rreq.fully_understand.as_ptr(),
                rreq.decode_completely.as_ptr(),
            ];
            for feature in &rreq.standard_features {
                out.push(core::ptr::from_ref(feature).cast());
                out.push(feature.mask.as_ptr());
            }
            for feature in &rreq.vendor_features {
                out.push(core::ptr::from_ref(feature).cast());
                out.push(feature.mask.as_ptr());
            }
            out
        };
        let entries = |jp2: &Jp2Metadata| -> Vec<*const u8> {
            addresses(jp2)
                .into_iter()
                .skip(2)
                .step_by(2)
                .collect::<Vec<_>>()
        };
        assert_eq!(entries(&first).len(), 140, "{at}");
        assert_eq!(entries(&again), entries(&first), "{at}");
        assert_eq!(entries(&longer), entries(&first), "{at}");
        if ml > 15 {
            // Masks over 15 bytes are not held in their entries, and those
            // read together share an allocation.
            let rreq = first.reader_requirements.as_ref().unwrap();
            let fuam = rreq.fully_understand.as_ptr();
            assert_eq!(fuam.wrapping_add(16), rreq.decode_completely.as_ptr());
            assert_eq!(addresses(&again), addresses(&first), "{at}");
            assert_eq!(addresses(&longer), addresses(&first), "{at}");
        }
        let rreq = first.reader_requirements.as_ref().unwrap();
        assert_eq!(rreq.standard_features[69].feature, 69, "{at}");
        assert_eq!(rreq.vendor_features[69].id, [69; 16], "{at}");
        assert_eq!(rreq.vendor_features[69].mask, vec![0x5A; usize::from(ml)]);
        assert_eq!(again, first, "{at}");
        assert_eq!(
            read_header_with(&bytes, &DecodeOptions::default())
                .unwrap()
                .jp2
                .unwrap(),
            first,
            "{at}"
        );
    }
}

/// A JP2 file whose `ftyp` lists 70 codes, whose `jp2h` holds a palette of
/// 70 entries by 3 columns with its `cmap` and a `cdef` of 70 entries, and
/// with a `uinf` of 70 UUIDs before the codestream and another after it.
fn header_boxes_file() -> Vec<u8> {
    let codestream = codestream();
    let mut ftyp = b"jp2 \0\0\0\0".to_vec();
    for code in 0..70u32 {
        ftyp.extend(if code == 0 {
            *b"jp2 "
        } else {
            code.to_be_bytes()
        });
    }
    let mut pclr = 70u16.to_be_bytes().to_vec();
    pclr.extend([3, 7, 7, 7]);
    pclr.extend((0..210).map(|v| v as u8));
    let cmap = [0, 0, 1, 0, 0, 0, 1, 1, 0, 0, 1, 2];
    let cdef: Vec<_> = (0..70).map(|i| (i % 3, 0, i % 3 + 1)).collect();
    let uinf = |fill: u8| {
        let mut ulst = 70u16.to_be_bytes().to_vec();
        for id in 0..70 {
            ulst.extend([id ^ fill; 16]);
        }
        let url = synth::bx(b"url ", b"\0\0\0\0x\0");
        synth::bx(b"uinf", &[synth::bx(b"ulst", &ulst), url].concat())
    };
    let bytes = synth::jp2_file(
        &[
            synth::ihdr_for(&codestream),
            synth::bx(b"colr", &synth::colr_enum(16)),
            synth::bx(b"pclr", &pclr),
            synth::bx(b"cmap", &cmap),
            synth::cdef(&cdef),
        ],
        &[uinf(0)],
        &codestream,
        &[uinf(0xFF)],
    );
    let standard = synth::JP2_SIGNATURE.len() + synth::ftyp_jp2().len();
    [
        &synth::JP2_SIGNATURE[..],
        &synth::bx(b"ftyp", &ftyp),
        &bytes[standard..],
    ]
    .concat()
}

/// The `ftyp`, the palette, the `cdef` and the UUIDs of each `uinf` are
/// read once: a later call, and a call on more bytes, share their entries,
/// over more than one block of them, with the palette applied and not.
#[test]
fn header_shares_the_header_boxes_across_calls() {
    let bytes = header_boxes_file();
    for raw in [false, true] {
        let options = DecodeOptions::default().with_raw_channels(raw);
        let mut decoder = IncrementalDecoder::new(options.clone()).unwrap();
        decoder.feed(&bytes);
        let first = header_of(&decoder).jp2.unwrap();
        let again = header_of(&decoder).jp2.unwrap();
        decoder.feed(&reported(b"more").concat());
        let longer = header_of(&decoder).jp2.unwrap();
        assert_eq!(longer.xml.len(), 1, "raw {raw}");
        assert_eq!(first.palette_applied, !raw);
        let addresses = |jp2: &Jp2Metadata| -> Vec<*const u8> {
            let palette = jp2.palette.as_ref().expect("a palette");
            let cdef = jp2.channel_definitions.as_ref().expect("a cdef");
            let mut out: Vec<*const u8> = vec![
                palette.columns().as_ptr().cast(),
                palette.entry(0).unwrap().as_ptr().cast(),
                palette.entry(69).unwrap().as_ptr().cast(),
            ];
            for at in [0, 69] {
                out.push(core::ptr::from_ref(&jp2.file_type.compatibility[at]).cast());
                out.push(core::ptr::from_ref(&cdef[at]).cast());
                for info in jp2.uuid_info.iter().take(2) {
                    out.push(core::ptr::from_ref(&info.ids[at]).cast());
                }
            }
            out
        };
        assert_eq!(addresses(&first).len(), 11, "raw {raw}");
        assert_eq!(addresses(&again), addresses(&first), "raw {raw}");
        assert_eq!(addresses(&longer), addresses(&first), "raw {raw}");
        assert_eq!(first.file_type.compatibility[69], 69u32.to_be_bytes());
        assert_eq!(first.channel_definitions.as_ref().unwrap().len(), 70);
        let palette = first.palette.as_ref().unwrap();
        assert_eq!(palette.entry(69), Some(&[207, 208, 209][..]));
        assert_eq!(first.uuid_info[1].ids[69], [69 ^ 0xFF; 16]);
        assert_eq!(again, first, "raw {raw}");
        assert_eq!(
            read_header_with(&bytes, &options).unwrap().jp2.unwrap(),
            first,
            "raw {raw}"
        );
    }
}
