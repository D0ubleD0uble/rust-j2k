//! The copies of the box bytes the metadata reports ([`Payload`]), made once
//! for each box over the calls of
//! [`IncrementalDecoder::header`](crate::IncrementalDecoder::header).

use super::metadata::Payload;

/// The payloads the metadata of the last header read copied, kept so that
/// a read of the same input grown longer shares them instead of copying the
/// bytes again: each with where its bytes start and end in the input, in
/// the order the read asked for them.
///
/// The bytes fed only grow, so the bytes at an offset of the input are the
/// same in each read, and a payload kept for a start and an end holds the
/// bytes any later read finds there. A read asks for the payloads in file
/// order, and asks a longer input for the same ones, then any new ones
/// after them, so each is found at the next place in the list. One not
/// found there is copied, and every kept payload from that place on is
/// dropped. So are those the read did not ask for, once it has built the
/// metadata: the list holds what the last metadata built reported, no
/// more. Empty payloads are not
/// kept, as they copy nothing.
///
/// Only whole boxes are reported by a read of a stream that may still
/// grow, so each payload is of bytes that no later byte changes. Every
/// payload is of its own bytes of the input, so together they hold at most
/// the bytes fed, plus a record of 32 bytes and an allocation header of 16
/// for each, in a list that grows by doubling.
#[derive(Debug, Default)]
pub(crate) struct Payloads {
    kept: Vec<(usize, usize, Payload)>,
}

impl Payloads {
    /// A copier for a read of `input` that goes on from these payloads.
    pub(crate) fn copier<'k>(&'k mut self, input: &[u8]) -> Copier<'k> {
        Copier {
            input: (input.as_ptr().addr(), input.len()),
            kept: Some(self),
            next: 0,
        }
    }
}

/// What a read builds the metadata's [`Payload`]s with: a copy of the bytes,
/// or, where it goes on from [`Payloads`], the payload kept for them.
pub(crate) struct Copier<'k> {
    /// Where the input starts in memory, and its length.
    input: (usize, usize),
    kept: Option<&'k mut Payloads>,
    /// The place in the list of the next payload asked for.
    next: usize,
}

impl Copier<'_> {
    /// A copier that keeps nothing: each payload is a copy.
    pub(crate) fn fresh() -> Self {
        Copier {
            input: (0, 0),
            kept: None,
            next: 0,
        }
    }

    /// The payload of `bytes`, a slice of the input.
    pub(crate) fn copy(&mut self, bytes: &[u8]) -> Payload {
        let Some(kept) = self.kept.as_deref_mut() else {
            return Payload::copy_of(bytes);
        };
        let (base, len) = self.input;
        let start = bytes.as_ptr().addr().wrapping_sub(base);
        // A slice that is not of the input, or is empty, is copied and not
        // kept. Every slice the metadata reads is of the input.
        let Some(end) = start
            .checked_add(bytes.len())
            .filter(|&end| end <= len && !bytes.is_empty())
        else {
            return Payload::copy_of(bytes);
        };
        if let Some((at, to, payload)) = kept.kept.get(self.next) {
            if (*at, *to) == (start, end) {
                debug_assert!(**payload == *bytes, "a kept payload of other bytes");
                self.next += 1;
                return payload.clone();
            }
        }
        kept.kept.truncate(self.next);
        let payload = Payload::copy_of(bytes);
        kept.kept.push((start, end, payload.clone()));
        self.next += 1;
        payload
    }

    /// The metadata is built: drop the payloads it did not ask for. A read
    /// that stops before it builds the metadata keeps them all.
    pub(crate) fn finish(self) {
        if let Some(kept) = self.kept {
            kept.kept.truncate(self.next);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A read that asks for the same bytes again shares the kept payload;
    /// one that asks for other bytes at that place copies them and drops
    /// the rest, and the list holds what the last read asked for.
    #[test]
    fn a_kept_payload_is_shared_and_one_out_of_place_drops_the_rest() {
        let input = b"abcdefghij".to_vec();
        let mut kept = Payloads::default();
        let first = {
            let mut copier = kept.copier(&input);
            let a = copier.copy(&input[0..2]);
            let b = copier.copy(&input[4..8]);
            (a, b)
        };
        assert_eq!(kept.kept.len(), 2);
        let mut copier = kept.copier(&input);
        let a = copier.copy(&input[0..2]);
        assert_eq!(a.as_ptr(), first.0.as_ptr());
        // Other bytes at the second place, from the same start: copied, and
        // the rest dropped.
        let c = copier.copy(&input[4..6]);
        assert_eq!(&c[..], b"ef");
        assert_ne!(c.as_ptr(), first.1.as_ptr());
        // An empty slice and one not of the input are copied, not kept.
        assert!(copier.copy(&input[9..9]).is_empty());
        assert_eq!(&copier.copy(b"zz")[..], b"zz");
        copier.finish();
        assert_eq!(kept.kept.len(), 2);
        // Other bytes to the same end: copied.
        let mut copier = kept.copier(&input);
        assert_eq!(copier.copy(&input[0..2]).as_ptr(), first.0.as_ptr());
        assert_eq!(&copier.copy(&input[2..6])[..], b"cdef");
        copier.finish();
        // A read that stops before the metadata keeps them; one that asks
        // for less leaves only what it asked for.
        {
            let _unfinished = kept.copier(&input);
        }
        assert_eq!(kept.kept.len(), 2);
        kept.copier(&input).finish();
        assert!(kept.kept.is_empty());
    }
}
