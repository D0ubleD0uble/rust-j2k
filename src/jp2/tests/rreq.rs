//! The Reader Requirements box (`rreq`, ISO/IEC 15444-2 M.11.1). OpenJPEG
//! skips it, so the samples never change. A malformed one is left out, and
//! `opj_decompress` decodes such a file to the same samples
//! (`docs/openjpeg-departures.md`).

use super::*;
use crate::{ReaderRequirements, StandardFeature, VendorFeature};

/// An `rreq` payload with masks of `ml` bytes: `FUAM` all `0xA0`, `DCM` all
/// `0xC0`, standard features 5 and 61, and one vendor feature.
fn payload(ml: u8) -> Vec<u8> {
    let mask = |byte: u8| vec![byte; usize::from(ml)];
    let mut out = vec![ml];
    out.extend(mask(0xA0));
    out.extend(mask(0xC0));
    out.extend_from_slice(&2u16.to_be_bytes());
    for (feature, byte) in [(5u16, 0x80), (61, 0x60)] {
        out.extend_from_slice(&feature.to_be_bytes());
        out.extend(mask(byte));
    }
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&[0x11; 16]);
    out.extend(mask(0x40));
    out
}

/// What [`payload`] holds.
fn expected(ml: u8) -> ReaderRequirements {
    let mask = |byte: u8| crate::Payload::copy_of(&vec![byte; usize::from(ml)]);
    let mut standard_features = crate::MetadataList::default();
    standard_features.extend([
        StandardFeature {
            feature: 5,
            mask: mask(0x80),
        },
        StandardFeature {
            feature: 61,
            mask: mask(0x60),
        },
    ]);
    let mut vendor_features = crate::MetadataList::default();
    vendor_features.extend([VendorFeature {
        id: [0x11; 16],
        mask: mask(0x40),
    }]);
    ReaderRequirements {
        mask_length: ml,
        fully_understand: mask(0xA0),
        decode_completely: mask(0xC0),
        standard_features,
        vendor_features,
    }
}

/// A minimal file with `rreq` boxes holding `payloads` right after `ftyp`.
fn with_rreq(payloads: &[&[u8]]) -> Vec<u8> {
    let mut boxes = vec![jp2_ftyp()];
    boxes.extend(payloads.iter().map(|p| bx(b"rreq", p)));
    boxes.extend([good_jp2h(), jp2c()]);
    file(&boxes)
}

/// The `rreq` that `decode` and `read_header` both report, after checking
/// the samples are the bare codestream's.
#[track_caller]
fn read(bytes: &[u8]) -> Option<ReaderRequirements> {
    assert_decodes_like_raw(bytes);
    let decoded = decode(bytes).unwrap().jp2.unwrap();
    assert_eq!(read_header(bytes).unwrap().jp2.unwrap(), decoded);
    decoded.reader_requirements
}

/// Every mask holds its own byte, so a mask taken from the wrong place
/// fails: at 16 and 255 the masks share an allocation.
#[test]
fn a_well_formed_rreq_is_read_at_every_mask_length() {
    for ml in [1, 2, 4, 8, 3, 0, 16, 255] {
        assert_eq!(
            read(&with_rreq(&[&payload(ml)])),
            Some(expected(ml)),
            "ML {ml}"
        );
    }
}

#[test]
fn an_rreq_after_the_codestream_is_read() {
    let bytes = file(&[jp2_ftyp(), good_jp2h(), jp2c(), bx(b"rreq", &payload(2))]);
    assert_eq!(read(&bytes), Some(expected(2)));
}

/// The first `rreq` counts, even when it is malformed.
#[test]
fn only_the_first_rreq_counts() {
    assert_eq!(
        read(&with_rreq(&[&payload(1), &payload(2)])),
        Some(expected(1))
    );
    assert_eq!(read(&with_rreq(&[&[], &payload(2)])), None);
}

#[test]
fn an_empty_rreq_is_left_out() {
    assert_eq!(read(&with_rreq(&[&[]])), None);
}

/// Cut at every byte short of its end, the box is left out.
#[test]
fn a_truncated_rreq_is_left_out() {
    let whole = payload(2);
    for len in 0..whole.len() {
        assert_eq!(read(&with_rreq(&[&whole[..len]])), None, "{len} bytes");
    }
}

#[test]
fn an_rreq_with_bytes_left_over_is_left_out() {
    let mut long = payload(1);
    long.push(0);
    assert_eq!(read(&with_rreq(&[&long])), None);
}

/// `ML` 255 over a body sized for `ML` 1: nothing is allocated from `ML`.
#[test]
fn an_rreq_whose_mask_length_overruns_it_is_left_out() {
    let mut bad = payload(1);
    bad[0] = 255;
    assert_eq!(read(&with_rreq(&[&bad])), None);
}

/// `NSF` or `NVF` 65535 over a body holding two and one entries: the counts
/// size nothing.
#[test]
fn an_rreq_whose_feature_count_overruns_it_is_left_out() {
    // ML 1: ML, FUAM, DCM, then NSF at 3; two 3-byte standard features, then
    // NVF at 11.
    for at in [3, 11] {
        let mut bad = payload(1);
        assert_eq!(&bad[at..at + 2], &[0, if at == 3 { 2 } else { 1 }]);
        bad[at..at + 2].copy_from_slice(&u16::MAX.to_be_bytes());
        assert_eq!(read(&with_rreq(&[&bad])), None, "count at {at}");
    }
}

/// The entry sizes `docs/resource-bounds.md` gives: 32 and 40 bytes on a
/// 64-bit target, 24 and 36 on a 32-bit one.
#[test]
fn a_feature_entry_is_the_size_the_docs_give() {
    let expected = if cfg!(target_pointer_width = "64") {
        [32, 40]
    } else {
        [24, 36]
    };
    assert_eq!(
        [size_of::<StandardFeature>(), size_of::<VendorFeature>()],
        expected
    );
}

/// A last `rreq` of length 0 after the codestream, which is read apart
/// from the other boxes, is reported when it is the first, and hidden by a
/// malformed first one.
#[test]
fn a_last_rreq_of_length_0_counts_only_as_the_first() {
    let with_open = |boxes: &[Vec<u8>]| {
        let mut bytes = file(boxes);
        bytes.extend([0, 0, 0, 0]);
        bytes.extend(b"rreq");
        bytes.extend(payload(2));
        bytes
    };
    let alone = with_open(&[jp2_ftyp(), good_jp2h(), jp2c()]);
    assert_eq!(read(&alone), Some(expected(2)));
    let after_bad = with_open(&[jp2_ftyp(), bx(b"rreq", &[]), good_jp2h(), jp2c()]);
    assert_eq!(read(&after_bad), None);
}
