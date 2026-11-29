//! The boxes the metadata reports, as a read builds them ([`Copier`]) and
//! as the walk after the codestream keeps them over the calls of
//! [`IncrementalDecoder::header`](crate::IncrementalDecoder::header)
//! ([`Lists`]).

use super::list::MetadataList;
use super::metadata::{
    ColorSpecification, IprBox, Payload, ReaderRequirements, UuidBox, UuidInfo, XmlBox,
};

/// What a read builds the metadata's [`Payload`]s with. The read runs twice
/// over the same boxes: first to note the slices it asks for, then to take
/// their payloads, copied together ([`Payload::copies_of`]), in the same
/// order.
pub(crate) enum Copier<'a> {
    /// The slices asked for so far.
    Measure(Vec<&'a [u8]>),
    /// The payloads of those slices, still to hand out.
    Emit(std::vec::IntoIter<Payload>),
}

impl<'a> Copier<'a> {
    /// The payload of `bytes`, a slice of the input: an empty one while
    /// measuring.
    pub(crate) fn copy(&mut self, bytes: &'a [u8]) -> Payload {
        match self {
            Copier::Measure(slices) => {
                slices.push(bytes);
                Payload::EMPTY
            }
            Copier::Emit(payloads) => {
                let payload = payloads.next().unwrap_or(Payload::EMPTY);
                debug_assert!(*payload == *bytes, "a payload of other bytes");
                payload
            }
        }
    }

    /// Run `read` to measure, then again with the payloads of what it
    /// asked for, and give the second answer.
    pub(crate) fn twice<T, E>(
        mut read: impl FnMut(&mut Copier<'a>) -> Result<T, E>,
    ) -> Result<T, E> {
        let mut measure = Copier::Measure(Vec::new());
        read(&mut measure)?;
        let Copier::Measure(slices) = measure else {
            unreachable!("a measuring copier stays one");
        };
        read(&mut Copier::Emit(Payload::copies_of(&slices).into_iter()))
    }
}

/// The boxes the metadata reported from a walk after the codestream
/// ([`AfterWalk`](super::boxes::AfterWalk)), kept with the walk, so that
/// the next read of the same input grown longer shares them and reads only
/// the boxes the walk has found since.
///
/// The bytes fed only grow, and the walk is kept only for one start, so a
/// longer input holds the same boxes before the codestream, the same
/// header, and the same boxes after it up to where the walk stood. The
/// lists hold the boxes before the codestream, then the first `records`
/// boxes the walk recorded, which the walk lets go of once they are in
/// here. A last box of length 0 is never in them: its contents grow with
/// the input.
#[derive(Debug, Default)]
pub(crate) struct Lists {
    /// How many boxes before the codestream the lists start with, once
    /// they are in.
    pub(crate) other: Option<usize>,
    /// How many of the walk's records are in.
    pub(crate) records: usize,
    pub(crate) xml: MetadataList<XmlBox>,
    pub(crate) uuid: MetadataList<UuidBox>,
    pub(crate) ipr: MetadataList<IprBox>,
    pub(crate) uuid_info: MetadataList<UuidInfo>,
    /// The first `rreq` among them, once one is: `None` inside for one that
    /// does not parse.
    pub(crate) rreq: Option<Option<ReaderRequirements>>,
    /// The header's `colr` specifications, and which one holds the ICC
    /// profile the color space is, once read.
    pub(crate) colr: Option<(Vec<ColorSpecification>, Option<usize>)>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The second pass gets the payloads of the slices the first asked for,
    /// in order, the small ones in one allocation.
    #[test]
    fn the_second_pass_gets_the_payloads_the_first_asked_for() {
        let input = b"abcdefghij".to_vec();
        let mut passes = 0;
        let payloads = Copier::twice(|copier| {
            passes += 1;
            let a = copier.copy(&input[0..2]);
            let empty = copier.copy(&input[5..5]);
            let b = copier.copy(&input[4..8]);
            Ok::<_, ()>((a, empty, b))
        })
        .unwrap();
        assert_eq!(passes, 2);
        assert_eq!(&payloads.0[..], b"ab");
        assert!(payloads.1.is_empty());
        assert_eq!(&payloads.2[..], b"efgh");
        // One allocation: the second starts where the first ends.
        assert_eq!(payloads.0.as_ptr().wrapping_add(2), payloads.2.as_ptr());
    }
}
