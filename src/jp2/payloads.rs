//! The boxes the metadata reports, as a read builds them ([`Copier`]) and
//! as the walk after the codestream keeps them over the calls of
//! [`IncrementalDecoder::header`](crate::IncrementalDecoder::header)
//! ([`Lists`]).

use std::sync::Arc;

use super::layout::BoxLayout;
use super::list::MetadataList;
use super::metadata::{
    ColorSpecification, FileType, IprBox, LabeledXml, Payload, ReaderRequirements, UuidBox,
    UuidInfo, WHOLE, XmlBox,
};

/// What a read builds the metadata's [`Payload`]s with. The read runs twice
/// over the same boxes: first to note the slices it asks for that go in a
/// shared chunk ([`Payload::shares`]), then, with those copied into chunks
/// of the exact size, to take their payloads in the same order. The first
/// pass builds nothing ([`keeps`](Self::keeps)).
pub(crate) enum Copier<'a> {
    /// The slices asked for so far that go in a chunk.
    Measure(Vec<&'a [u8]>),
    /// The chunks those slices were copied into, in order, and where the
    /// next payload starts: in which chunk, and where in it.
    Emit {
        chunks: Vec<Arc<[u8]>>,
        at: usize,
        offset: usize,
    },
}

/// The most bytes in one chunk, 16 MiB. A [`Payload`] counts them in a
/// `u32`, under [`WHOLE`], and an allocation may hold at most `isize::MAX`
/// bytes, 2 GiB on a 32-bit target, where a larger chunk is refused with a
/// panic, not as the allocation failure it would be. A small chunk also
/// keeps less of the input alive for one payload a caller holds.
const CHUNK: usize = 1 << 24;
const _: () = assert!(CHUNK < WHOLE as usize && CHUNK <= i32::MAX as usize);

impl<'a> Copier<'a> {
    /// The payload of `bytes`, a slice of the input: an empty one while
    /// measuring.
    pub(crate) fn copy(&mut self, bytes: &'a [u8]) -> Payload {
        let shares = Payload::shares(bytes.len());
        match self {
            Copier::Measure(slices) => {
                if shares {
                    slices.push(bytes);
                }
                Payload::EMPTY
            }
            Copier::Emit { .. } if !shares => Payload::copy_of(bytes),
            Copier::Emit { chunks, at, offset } => {
                // A slice that does not fit went in the next chunk, as
                // `twice` fills them.
                if chunks
                    .get(*at)
                    .is_some_and(|chunk| *offset + bytes.len() > chunk.len())
                {
                    *at += 1;
                    *offset = 0;
                }
                let Some(chunk) = chunks.get(*at) else {
                    debug_assert!(false, "a payload not measured");
                    return Payload::copy_of(bytes);
                };
                // Under `WHOLE`: a chunk holds at most `CHUNK` bytes.
                let payload = Payload::share(chunk, *offset as u32, bytes.len() as u32);
                *offset += bytes.len();
                debug_assert!(*payload == *bytes, "a payload of other bytes");
                payload
            }
        }
    }

    /// Whether this pass keeps what it builds: the first only measures.
    pub(crate) fn keeps(&self) -> bool {
        matches!(self, Copier::Emit { .. })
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
        // The chunks' sizes first, filled in order up to `CHUNK`, so each is
        // allocated once at its size and filled in place.
        let mut sizes = Vec::new();
        let mut size = 0;
        for slice in &slices {
            if size + slice.len() > CHUNK {
                sizes.push(size);
                size = 0;
            }
            size += slice.len();
        }
        if size > 0 {
            sizes.push(size);
        }
        let mut slices = slices.into_iter();
        let chunks = sizes
            .into_iter()
            .map(|size| {
                let mut chunk: Arc<[u8]> = core::iter::repeat_n(0, size).collect();
                if let Some(bytes) = Arc::get_mut(&mut chunk) {
                    let mut at = 0;
                    while at < size {
                        let Some(slice) = slices.next() else { break };
                        bytes[at..at + slice.len()].copy_from_slice(slice);
                        at += slice.len();
                    }
                } else {
                    debug_assert!(false, "a new chunk is shared");
                }
                chunk
            })
            .collect();
        // The slices' list is as long as the payloads are many: let go of
        // it before the second pass builds the metadata.
        drop(slices);
        read(&mut Copier::Emit {
            chunks,
            at: 0,
            offset: 0,
        })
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
#[derive(Debug, Default, Clone)]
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
    /// The `xml ` boxes inside the `asoc` boxes, how many of them the
    /// bounds counted (those left out not among them), and how many boxes
    /// the bounds left out (see [`asoc`](super::asoc)).
    pub(crate) asoc: MetadataList<LabeledXml>,
    pub(crate) asoc_taken: usize,
    pub(crate) asoc_left_out: usize,
    /// The first `rreq` among them, once one is: `None` inside for one that
    /// does not parse.
    pub(crate) rreq: Option<Option<ReaderRequirements>>,
    /// The header's `colr` specifications, and which one holds the ICC
    /// profile the color space is, once read.
    pub(crate) colr: Option<(MetadataList<ColorSpecification>, Option<usize>)>,
    /// The `ftyp` box's fields, once read.
    pub(crate) file_type: Option<FileType>,
    /// The header's palette and channel definition boxes, once read
    /// ([`box_layout`](super::box_layout)).
    pub(crate) layout: Option<BoxLayout>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jp2::metadata::{Repr, SHARED};

    /// The second pass gets the payloads of the slices the first asked for,
    /// in order: the short ones held in themselves, the others up to 4 KiB
    /// in one allocation, and a longer one in its own.
    #[test]
    fn the_second_pass_gets_the_payloads_the_first_asked_for() {
        let input: Vec<u8> = (0..=255).cycle().take(10_000).collect();
        let ranges = [
            0..16,
            5..5,
            20..35,
            40..60,
            100..4196,
            4200..8297,
            9000..9017,
        ];
        let mut passes = 0;
        let payloads = Copier::twice(|copier| {
            passes += 1;
            Ok::<_, ()>(ranges.clone().map(|range| copier.copy(&input[range])))
        })
        .unwrap();
        assert_eq!(passes, 2);
        for (payload, range) in payloads.iter().zip(ranges) {
            assert_eq!(&payload[..], &input[range]);
        }
        // One allocation for 16 to 4096 bytes: each starts where the last
        // of them ends.
        let [a, _, short, b, c, large, d] = &payloads;
        assert_eq!(a.as_ptr().wrapping_add(16), b.as_ptr());
        assert_eq!(b.as_ptr().wrapping_add(20), c.as_ptr());
        assert_eq!(c.as_ptr().wrapping_add(4096), d.as_ptr());
        // 15 bytes are held in the payload, so a clone copies them.
        assert!(matches!(short.0, Repr::Inline { len: 15, .. }));
        assert_ne!(short.clone().as_ptr(), short.as_ptr());
        assert!(matches!(large.0, Repr::Shared { len: WHOLE, .. }));
        assert_eq!(large.clone().as_ptr(), large.as_ptr());
        // 3 words on a 64-bit target; on a 32-bit one 20 bytes, as the
        // 16 bytes held in it take one more word for which variant it is.
        let expected = if cfg!(target_pointer_width = "64") {
            24
        } else {
            20
        };
        assert_eq!(size_of::<Payload>(), expected);
    }

    /// Payloads that fill more than one chunk go in several, each at most
    /// `CHUNK` bytes, and each payload in one of them whole.
    #[test]
    fn payloads_past_a_chunk_go_in_the_next() {
        let one: Vec<u8> = (0..=255).cycle().take(SHARED).collect();
        let count = CHUNK / SHARED + 3;
        let payloads = Copier::twice(|copier| {
            Ok::<_, ()>((0..count).map(|_| copier.copy(&one)).collect::<Vec<_>>())
        })
        .unwrap();
        let chunk_of = |payload: &Payload| match &payload.0 {
            Repr::Shared { chunk, .. } => (Arc::as_ptr(chunk) as *const u8, chunk.len()),
            Repr::Inline { .. } => panic!("a payload of {SHARED} bytes held inline"),
        };
        let mut chunks: Vec<_> = payloads.iter().map(chunk_of).collect();
        chunks.dedup();
        assert_eq!(
            chunks.len(),
            2,
            "{:?}",
            chunks.iter().map(|c| c.1).collect::<Vec<_>>()
        );
        assert!(chunks.iter().all(|&(_, len)| len <= CHUNK));
        assert!(payloads.iter().all(|payload| payload[..] == one[..]));
    }
}
