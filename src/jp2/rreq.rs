//! The Reader Requirements box (`rreq`, ISO/IEC 15444-2 M.11.1).
//!
//! ```text
//! ML    1 byte    the length of every mask in bytes
//! FUAM  ML bytes
//! DCM   ML bytes
//! NSF   2 bytes   then NSF times: SF (2 bytes), SM (ML bytes)
//! NVF   2 bytes   then NVF times: VF (16 bytes), VM (ML bytes)
//! ```
//!
//! OpenJPEG skips `rreq`, so a malformed one never fails a decode there
//! (`opj_decompress` decodes file5 with its `NSF` raised to 65535, or its `ML`
//! to 255, to the same samples). Here the box is read when it holds exactly
//! these fields and skipped when it is cut short or has bytes left over. Every
//! field is read from the payload with a bounds check before it is used, and
//! each entry takes at least two bytes of it, so the lists are bounded by the
//! payload's length and nothing is allocated from a count.

use super::Payload;
use super::list::Extender;
use super::metadata::{ReaderRequirements, StandardFeature, VendorFeature};
use super::payloads::Copier;

/// Read an `rreq` box's contents, or `None` when it is malformed. The masks
/// are built with `copier` from their bytes, slices of `payload`, so they
/// share its chunks. While `copier` only measures, nothing is built and
/// `None` comes back: the box is checked, and walked again only when its
/// masks are long enough to go in a chunk ([`Payload::shares`]).
pub(crate) fn read<'a>(payload: &'a [u8], copier: &mut Copier<'a>) -> Option<ReaderRequirements> {
    let mask_length = fields(payload, |_| {})?;
    if !copier.keeps() {
        if Payload::shares(usize::from(mask_length)) {
            fields(payload, |field| {
                copier.copy(field.mask());
            });
        }
        return None;
    }
    let (mut fully_understand, mut decode_completely) = (Payload::EMPTY, Payload::EMPTY);
    let mut standard_features = Extender::default();
    let mut vendor_features = Extender::default();
    fields(payload, |field| match field {
        Field::FullyUnderstand(mask) => fully_understand = copier.copy(mask),
        Field::DecodeCompletely(mask) => decode_completely = copier.copy(mask),
        Field::Standard(feature, mask) => standard_features.push(StandardFeature {
            feature,
            mask: copier.copy(mask),
        }),
        Field::Vendor(id, mask) => vendor_features.push(VendorFeature {
            id,
            mask: copier.copy(mask),
        }),
    })?;
    Some(ReaderRequirements {
        mask_length,
        fully_understand,
        decode_completely,
        standard_features: standard_features.finish(),
        vendor_features: vendor_features.finish(),
    })
}

/// One field of an `rreq` box after `ML`, with its mask.
enum Field<'a> {
    FullyUnderstand(&'a [u8]),
    DecodeCompletely(&'a [u8]),
    Standard(u16, &'a [u8]),
    Vendor([u8; 16], &'a [u8]),
}

impl<'a> Field<'a> {
    /// The field's mask.
    fn mask(&self) -> &'a [u8] {
        match *self {
            Field::FullyUnderstand(mask)
            | Field::DecodeCompletely(mask)
            | Field::Standard(_, mask)
            | Field::Vendor(_, mask) => mask,
        }
    }
}

/// Give `visit` each field of an `rreq` payload in box order, and return
/// `ML`, or `None` when the payload does not hold exactly the fields its
/// counts give. A malformed payload may have given `visit` some fields
/// first; nothing is allocated here.
fn fields<'a>(payload: &'a [u8], mut visit: impl FnMut(Field<'a>)) -> Option<u8> {
    let mut reader = Reader(payload);
    let mask_length = reader.take::<1>()?[0];
    let mask = |reader: &mut Reader<'a>| reader.bytes(usize::from(mask_length));
    visit(Field::FullyUnderstand(mask(&mut reader)?));
    visit(Field::DecodeCompletely(mask(&mut reader)?));
    for _ in 0..u16::from_be_bytes(*reader.take::<2>()?) {
        let feature = u16::from_be_bytes(*reader.take::<2>()?);
        visit(Field::Standard(feature, mask(&mut reader)?));
    }
    for _ in 0..u16::from_be_bytes(*reader.take::<2>()?) {
        let id = *reader.take::<16>()?;
        visit(Field::Vendor(id, mask(&mut reader)?));
    }
    reader.0.is_empty().then_some(mask_length)
}

/// The unread rest of a payload.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    /// The next `N` bytes, or `None` when fewer are left.
    fn take<const N: usize>(&mut self) -> Option<&'a [u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(head)
    }

    /// The next `len` bytes, or `None` when fewer are left.
    fn bytes(&mut self, len: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(head)
    }
}
