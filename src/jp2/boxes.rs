//! The JP2 box reader (ISO/IEC 15444-1 I.4): a box is `LBox` (4 bytes),
//! `TBox` (4 bytes), an optional 8-byte `XLBox`, then its contents.
//!
//! The reader walks a byte slice, so a box's contents are a sub-slice of the
//! input and nothing is allocated from a length field. Every length is checked
//! against the bytes its parent actually holds before it is used:
//!
//! - `LBox == 1`: the length is the 64-bit `XLBox`, which must cover its own
//!   16-byte header.
//! - `LBox == 0`: the box runs to the end of the file. That is only possible
//!   for the last box of the file, so it is accepted at the top level and
//!   rejected inside a superbox (OpenJPEG rejects it there too).
//! - `LBox` of 2..=7 is shorter than the box's own header.
//! - A box longer than the bytes left in its parent is truncated.
//!
//! A top-level `jp2c` is the exception to the last two rules: OpenJPEG ignores
//! the codestream box's length and reads the codestream to its end, so a `jp2c`
//! whose `LBox` is 2..=7 or whose `XLBox` is below 16 runs to the end of the
//! file, and one that runs past the end of the file is clamped to it. Where
//! the codestream actually ends is the caller's to find (see
//! [`super::after`]); the codestream parser still rejects one that is cut
//! short.
//!
//! Each fault is an [`Error::FileFormat`], and the reader stops after the
//! first one. At the top level, where the input may still be arriving, the
//! file ending inside a box is [`Error::Incomplete`] instead: inside its
//! 8-byte header, its `XLBox`, or its contents (a length damaged to reach
//! past the end of the file looks the same). Inside a superbox, whose
//! contents are whole, a box that runs past them stays `FileFormat`.
//! [`walk_after_codestream_kept`] applies OpenJPEG's looser rule to the bytes
//! after the codestream.

use super::after;
use super::payloads::Lists;
use crate::{Error, Result};

/// One box: its type and its contents (the bytes after the header).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Jp2Box<'a> {
    /// `TBox`, the four-character box type.
    pub(crate) kind: [u8; 4],
    /// The box contents, header excluded.
    pub(crate) payload: &'a [u8],
}

/// A four-character box type as printable text: `jp2h`, `xml `, or escaped
/// bytes for a type that is not ASCII.
pub(crate) fn type_name(kind: [u8; 4]) -> String {
    TypeName(kind).to_string()
}

/// [`type_name`] as it is written, building no `String`, for a walk that
/// names a box only if it fails.
struct TypeName([u8; 4]);

impl std::fmt::Display for TypeName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0
            .iter()
            .flat_map(|&b| std::ascii::escape_default(b))
            .try_for_each(|c| std::fmt::Write::write_char(f, char::from(c)))
    }
}

/// Iterates the boxes laid end to end in one byte slice: the whole file, or
/// one superbox's contents.
pub(crate) struct Boxes<'a> {
    data: &'a [u8],
    pos: usize,
    /// Where the last box read starts: its header, or where the read of the
    /// box at fault started.
    last_start: usize,
    /// Whether `LBox == 0` ("to the end of the file") is allowed here. Only the
    /// top level reaches the end of the file.
    open_ended: bool,
    /// What `data` is, for error messages ("the file", "the `jp2h` box").
    parent: &'static str,
    /// Set once an error has been returned, so the iterator then ends.
    done: bool,
    /// Whether the last box read had `LBox == 0`.
    last_open_ended: bool,
    /// Whether the last box read ends where its header says, within
    /// `data` (see [`last_was_whole`](Self::last_was_whole)).
    last_whole: bool,
    /// The type of the box being read when the input ended inside it, once
    /// its type field was read.
    cut_kind: Option<[u8; 4]>,
    /// Whether the input ended inside that box's `XLBox` field while it can
    /// still be below 16.
    cut_in_length: bool,
    /// Whether the last error was of `data` ending inside the box: inside
    /// its header, its `XLBox` or its contents.
    cut_short: bool,
}

impl<'a> Boxes<'a> {
    /// The top-level boxes of a file, starting at `start`.
    pub(crate) fn top_level(file: &'a [u8], start: usize) -> Self {
        Boxes {
            data: file,
            pos: start,
            last_start: start,
            open_ended: true,
            parent: "the file",
            done: false,
            last_open_ended: false,
            last_whole: false,
            cut_kind: None,
            cut_in_length: false,
            cut_short: false,
        }
    }

    /// The child boxes of a superbox, given its contents.
    pub(crate) fn children(payload: &'a [u8], parent: &'static str) -> Self {
        Boxes {
            data: payload,
            pos: 0,
            last_start: 0,
            open_ended: false,
            parent,
            done: false,
            last_open_ended: false,
            last_whole: false,
            cut_kind: None,
            cut_in_length: false,
            cut_short: false,
        }
    }

    /// Where the next box starts: just after the last box read whole.
    pub(crate) fn pos(&self) -> usize {
        self.pos
    }

    /// Where the last box read starts in the data: its header.
    pub(crate) fn last_start(&self) -> usize {
        self.last_start
    }

    /// Where the contents of `last`, the last box read, start in the data:
    /// they end where the next box starts.
    pub(crate) fn payload_start(&self, last: &Jp2Box<'_>) -> usize {
        self.pos.saturating_sub(last.payload.len())
    }

    /// The data the boxes are in.
    pub(crate) fn data(&self) -> &'a [u8] {
        self.data
    }

    /// The bytes after the last box read, not yet walked.
    pub(crate) fn rest(&self) -> &'a [u8] {
        self.data.get(self.pos..).unwrap_or_default()
    }

    /// Whether the last box read had length 0, running to the end of the file.
    pub(crate) fn last_was_open_ended(&self) -> bool {
        self.last_open_ended
    }

    /// Whether the last box read ends where its header says, within the
    /// data: its length is neither 0 nor, for a `jp2c`, one read as running
    /// to the end of the file, and the data hold all of it. Then no byte
    /// appended to the data changes its contents.
    pub(crate) fn last_was_whole(&self) -> bool {
        self.last_whole
    }

    /// The type of the top-level box the input ended inside, when the last
    /// read was [`Error::Incomplete`] after the box's `TBox` field. A check
    /// that needs only the type can still be made on it.
    pub(crate) fn cut_kind(&self) -> Option<[u8; 4]> {
        self.cut_kind
    }

    /// Whether the input ended inside the `XLBox` field of the box
    /// [`cut_kind`](Self::cut_kind) names while it can still be below 16: its
    /// length, which can still be at fault, is not in yet. Never for a
    /// top-level `jp2c`, whose length neither faults nor cuts the box at
    /// any value: an `LBox` of 0 or 2 to 7 and an `XLBox` below 16 run it
    /// to the end of the file, and a longer length is clamped to the input.
    pub(crate) fn cut_in_length(&self) -> bool {
        self.cut_in_length
    }

    /// Whether the last error was of the data ending inside the box being
    /// read: inside its header, its `XLBox` or its contents. More bytes in
    /// the parent change such an error. Any other fault is of the box's
    /// length fields, held whole.
    pub(crate) fn cut_short(&self) -> bool {
        self.cut_short
    }

    /// Read the box at `self.pos` and step past it.
    fn read(&mut self) -> Result<Jp2Box<'a>> {
        let rest = self.data.get(self.pos..).unwrap_or_default();
        // Cleared below at a fault of a length field held whole, and once
        // the data hold the box.
        self.cut_short = true;
        let (lbox, kind) = match rest {
            [a, b, c, d, t0, t1, t2, t3, ..] => {
                (u32::from_be_bytes([*a, *b, *c, *d]), [*t0, *t1, *t2, *t3])
            }
            _ if self.open_ended => {
                return Err(Error::incomplete(format!(
                    "the input ends inside a box header, after {} of its 8 bytes",
                    rest.len()
                )));
            }
            _ => {
                return Err(Error::file_format(format!(
                    "a box header needs 8 bytes but {} remain in {}",
                    rest.len(),
                    self.parent
                )));
            }
        };
        self.cut_kind = Some(kind);
        // The top-level codestream box, whose length OpenJPEG does not use.
        let codestream = self.open_ended && &kind == b"jp2c";
        // An `XLBox` below 16 is a fault, which bytes still to come can make
        // only while those in are all 0. A codestream box's never is.
        self.cut_in_length = lbox == 1
            && !codestream
            && rest.len() < 16
            && rest.get(8..).is_some_and(|xl| xl.iter().all(|&b| b == 0));
        // Written only into an error.
        let name = TypeName(kind);
        self.last_open_ended = lbox == 0;

        // The box's total length (header included) and its header length. A
        // codestream box too short for its own header runs to the end of the
        // file, like one of length 0. `declared` is whether the length is
        // the one the header gives.
        let (length, header, declared): (u64, usize, bool) = match lbox {
            0 if self.open_ended => (rest.len() as u64, 8, false),
            0 => {
                self.cut_short = false;
                return Err(Error::file_format(format!(
                    "box `{name}` in {} has length 0 (to the end of the file), which only the \
                     last box of the file may use",
                    self.parent
                )));
            }
            1 => {
                let Some(xl) = rest.get(8..16) else {
                    if self.open_ended {
                        return Err(Error::incomplete(format!(
                            "the input ends inside the 16-byte header of box `{name}`"
                        )));
                    }
                    return Err(Error::file_format(format!(
                        "box `{name}` has a 64-bit length but its `XLBox` field is truncated"
                    )));
                };
                let mut be = [0u8; 8];
                be.copy_from_slice(xl);
                let xlbox = u64::from_be_bytes(be);
                match xlbox {
                    0..16 if codestream => (rest.len() as u64, 16, false),
                    0..16 => {
                        self.cut_short = false;
                        return Err(Error::file_format(format!(
                            "box `{name}` has `XLBox` {xlbox}, shorter than its 16-byte header"
                        )));
                    }
                    _ => (xlbox, 16, true),
                }
            }
            2..=7 if codestream => (rest.len() as u64, 8, false),
            2..=7 => {
                self.cut_short = false;
                return Err(Error::file_format(format!(
                    "box `{name}` has length {lbox}, shorter than its 8-byte header"
                )));
            }
            n => (u64::from(n), 8, true),
        };

        // OpenJPEG reads a codestream to its end whatever its box says, so a
        // top-level `jp2c` that runs past the end of the file is clamped.
        self.last_whole = declared && length <= rest.len() as u64;
        let length = if codestream {
            length.min(rest.len() as u64)
        } else {
            length
        };
        if length > rest.len() as u64 && self.open_ended {
            return Err(Error::incomplete(format!(
                "the input ends inside box `{name}`, which is {length} bytes, after {} of them",
                rest.len()
            )));
        }
        if length > rest.len() as u64 {
            return Err(Error::file_format(format!(
                "box `{name}` is {length} bytes but only {} remain in {}",
                rest.len(),
                self.parent
            )));
        }
        self.cut_short = false;
        // `length <= rest.len()`, so it fits a usize and the slices below are
        // in bounds; `header <= length` was checked per form above.
        let length = length as usize;
        let payload = rest.get(header..length).ok_or_else(|| {
            Error::inconsistent(format!("box `{name}` bounds checked but not sliceable"))
        })?;
        self.pos = self
            .pos
            .checked_add(length)
            .ok_or_else(|| Error::inconsistent("box offset overflow"))?;
        // A `jp2c` box is sliced, not read: the walk that finds where its
        // codestream ends counts what it steps over.
        #[cfg(test)]
        if self.open_ended && !codestream {
            super::tests::BOX_BYTES.with(|read| read.set(read.get() + length as u64));
        }
        self.cut_kind = None;
        Ok(Jp2Box { kind, payload })
    }
}

impl<'a> Iterator for Boxes<'a> {
    type Item = Result<Jp2Box<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done || self.pos >= self.data.len() {
            return None;
        }
        self.last_start = self.pos;
        let item = self.read();
        self.done = item.is_err();
        Some(item)
    }
}

/// The box types OpenJPEG has a reader for: the top-level `jP  `, `ftyp` and
/// `jp2h`, and the `jp2h` children it also reads at the top level. After the
/// codestream, a box of one of these types that runs past the end of the file
/// is an error; any other such box ends the walk.
pub(crate) const READ_BY_OPENJPEG: [&[u8; 4]; 9] = [
    b"jP  ", b"ftyp", b"jp2h", b"ihdr", b"colr", b"bpcc", b"pclr", b"cmap", b"cdef",
];

/// Whether the metadata (`passthrough` in [`super`]) copies a box of type
/// `kind` holding `payload`, read whole after the codestream, given whether
/// an `rreq` came before it there (`rreq_seen`): an `xml `, `jp2i` or
/// `uinf`, a `uuid` long enough for its 16-byte identifier, and the first
/// `rreq`. Only the first top-level `rreq` is read, and one before the
/// codestream comes before any here, so a later one is never read.
fn reported_after(kind: [u8; 4], payload: &[u8], rreq_seen: bool) -> bool {
    match &kind {
        b"xml " | b"jp2i" | b"uinf" | b"asoc" => true,
        b"uuid" => payload.len() >= 16,
        b"rreq" => !rreq_seen,
        _ => false,
    }
}

/// What [`walk_after_codestream_kept`] found: the whole boxes it stepped over
/// that a reader reads, in file order, and the length fault that ended it,
/// if one did.
#[derive(Debug, Clone)]
pub(crate) struct AfterCodestream<'a> {
    /// The boxes walked that the metadata copies ([`reported_after`]), in
    /// file order, if the walk reports them, and the last box walked
    /// whatever its type when it has length 0, as [`Self::open`] is of it.
    /// The other whole boxes are left out: those [`after::check`] reads
    /// are read into [`AfterWalk::checked`] instead, once each.
    pub(crate) boxes: BoxList<'a>,
    /// The fault that ended the walk: a box whose `LBox` is 2..=7 or whose
    /// `XLBox` is below 16, or a box OpenJPEG reads that runs past the end of
    /// the file. It comes after every box in `boxes`.
    pub(crate) fault: Option<Error>,
    /// Whether the input ends inside the box the walk ended on, so that more
    /// bytes can still change that box: the fault is a box that runs past the
    /// end of the input, or, with no fault, the last box in `boxes` has
    /// `LBox` 0 and runs to the end.
    pub(crate) open: bool,
    /// Whether the walk stopped for good on bytes already in, so no byte
    /// appended to the input reaches it: at a `jp2c`, at an `XLBox` of 2^32
    /// or more, or at a box of length 0 with 2^32 bytes or more from its
    /// start.
    pub(crate) ended: bool,
    /// The bytes after the last box walked where the input ends inside the
    /// next box's header, before the end of its `LBox` and type; empty
    /// otherwise.
    pub(crate) cut_header: &'a [u8],
}

/// Where a [`walk_after_codestream_kept`] stood, to go on from on a longer
/// input that starts with the same bytes: after the last box it read whole
/// by a length its header gives, with the records of the boxes before
/// there that it holds. Such a box is read the same in any longer input,
/// and so is every box before it, so a walk from the start of that input
/// steps through the same boxes to the same place. A box of length 0 runs
/// to the end of the input, and a box cut short or at fault may read
/// otherwise with more bytes, so the walk is never kept past either.
#[derive(Debug, Default)]
pub(crate) struct AfterWalk {
    /// Where the walk starts, an offset of the input: the walk is kept for
    /// a walk from there alone.
    from: usize,
    /// Where the next box starts, from `from`.
    pos: usize,
    /// Whether the walk holds the boxes the metadata copies
    /// ([`reported_after`]), and whether it hands the boxes
    /// [`after::check`] reads to [`after::fold`]. A walk kept for one
    /// pair is kept for it alone.
    reports: bool,
    checks: bool,
    /// The boxes before `pos` that the metadata copies and that
    /// [`reported`](Self::reported) does not hold yet: the type, and where
    /// the contents start and end, from `from`. 24 bytes each.
    boxes: Vec<([u8; 4], usize, usize)>,
    /// How many records the walk let go of before `boxes`, as `reported`
    /// holds them.
    skipped: usize,
    /// The metadata's lists of the boxes before the codestream and of the
    /// records let go of ([`Lists`]).
    pub(crate) reported: Lists,
    /// Whether an `rreq` is among them.
    rreq_seen: bool,
    /// Whether `boxes` is out with the last walk's answer
    /// ([`BoxList`]) and has not come back.
    lent: bool,
    /// The boxes before `pos` that [`after::check`] reads
    /// ([`after::CHECKED`]) and that [`after::fold`] has not yet read, the
    /// same way. It takes them on each call, with the list's room.
    pub(crate) unchecked: Vec<([u8; 4], usize, usize)>,
    /// What [`after::check`] gives on the boxes [`after::fold`] has read.
    pub(crate) checked: Option<after::Folded>,
    /// What [`after::fold`] read of the box of length 0 at `pos`, where
    /// the walk stopped on one. The walk never goes past it.
    pub(crate) open: Option<after::OpenRead>,
}

/// A box after the codestream that [`AfterWalk`] keeps: the type, and
/// where the contents start and end, from where the walk starts.
pub(crate) type Record = ([u8; 4], usize, usize);

/// The boxes a [`walk_after_codestream_kept`] gives
/// ([`AfterCodestream::boxes`]): those it holds a record of, read from the
/// walk's input, then the last box walked when it has length 0. The
/// records are the walk's own, lent out with its answer, so a call builds
/// no list of them; [`AfterWalk::give_back`] takes them back.
#[derive(Clone)]
pub(crate) struct BoxList<'a> {
    /// The walk's input, which every record is within.
    rest: &'a [u8],
    /// The records the walk holds, after the `skipped` it let go of.
    records: Vec<Record>,
    skipped: usize,
    /// The last box, of length 0, if the walk ended on one.
    last: Option<Jp2Box<'a>>,
}

impl<'a> BoxList<'a> {
    /// The box of `record`. The walk records only boxes within its input:
    /// a record past it is [`Error::Inconsistent`].
    fn of(&self, &(kind, start, end): &Record) -> Result<Jp2Box<'a>> {
        let payload = self
            .rest
            .get(start..end)
            .ok_or_else(|| Error::inconsistent("a record past the walk's input"))?;
        Ok(Jp2Box { kind, payload })
    }

    /// The boxes, in file order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = Result<Jp2Box<'a>>> + '_ {
        self.records
            .iter()
            .map(|record| self.of(record))
            .chain(self.last.map(Ok))
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.records.len() + usize::from(self.last.is_some())
    }

    /// The boxes but the last when it has length 0 ([`Self::open_last`]),
    /// in file order, from the `done`th record the walk made on: those read
    /// whole by their length, which a longer input holds the same. A walk
    /// that let go of a record from there on, or holds fewer than `done`,
    /// is [`Error::Inconsistent`].
    pub(crate) fn whole_from(
        &self,
        done: usize,
    ) -> Result<impl Iterator<Item = Result<Jp2Box<'a>>> + '_> {
        let from = done
            .checked_sub(self.skipped)
            .filter(|&from| from <= self.records.len())
            .ok_or_else(|| Error::inconsistent("the walk's records do not go on from the lists"))?;
        Ok(self.records[from..].iter().map(|record| self.of(record)))
    }

    /// How many records the walk made: those it let go of and those it
    /// holds.
    pub(crate) fn recorded(&self) -> usize {
        self.skipped + self.records.len()
    }

    /// The last box walked, when it has length 0.
    pub(crate) fn open_last(&self) -> Option<Jp2Box<'a>> {
        self.last
    }

    /// The type of the last box walked, when it has length 0. The records
    /// do not tell the last box: the walk lets go of those the metadata
    /// holds.
    pub(crate) fn last_kind(&self) -> Option<[u8; 4]> {
        self.last.map(|last| last.kind)
    }

    /// The box at `index`.
    #[cfg(test)]
    pub(crate) fn get(&self, index: usize) -> Option<Jp2Box<'a>> {
        self.iter().nth(index)?.ok()
    }
}

impl core::fmt::Debug for BoxList<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl AfterWalk {
    /// Where the next box starts, from where the walk starts: the box the
    /// last walk ended on.
    pub(crate) fn next_box(&self) -> usize {
        self.pos
    }

    /// Take back the records the last walk lent out with `boxes`, its
    /// answer, so that the next walk goes on from them.
    /// The records [`reported`](Self::reported) holds are let go of.
    pub(crate) fn give_back(&mut self, boxes: BoxList<'_>) {
        if self.lent {
            let mut records = boxes.records;
            let held = self
                .reported
                .records
                .saturating_sub(self.skipped)
                .min(records.len());
            records.drain(..held);
            // A walk that went over many boxes at once does not keep their
            // room.
            if records.is_empty() && records.capacity() > 64 {
                records = Vec::new();
            }
            self.boxes = records;
            self.skipped += held;
            self.lent = false;
        }
    }
}

/// Walk the bytes after the codestream the way OpenJPEG does after decoding
/// (`opj_jp2_read_header_procedure`, run again by `opj_jp2_end_decompress`).
///
/// - Fewer than 8 bytes left, a truncated `XLBox`, or an `XLBox` of 2^32 or
///   more ends the walk quietly, as does a `jp2c`.
/// - `LBox` 0 is a box that runs to the end of the file.
/// - A box shorter than its own header is a fault.
/// - A box that runs past the end of the file is a fault if OpenJPEG reads
///   its type ([`READ_BY_OPENJPEG`]); any other ends the walk quietly.
///
/// Nothing here reads a box's contents but a `uuid`'s length; [`after::fold`]
/// and [`after::check`] run OpenJPEG's box readers over them, and the
/// metadata copies the `xml `, `uuid`, `jp2i` and `uinf` boxes and the
/// first `rreq`.
///
/// The walk is of `rest`, which starts at offset `from` of
/// the input, going on from where `kept` stood if it was kept for a walk
/// from there on an input that this one extends, and keeping where this
/// walk stands in it. The bytes fed only grow, so a walk kept from `from`
/// on a no longer `rest` went over the same bytes. Each box is stepped
/// over once over the calls, but the box the walk ends on, which is read
/// again on each. `reports` is whether it holds the boxes the metadata
/// copies, and `checks` whether it keeps the boxes [`after::check`] reads
/// for [`after::fold`].
pub(crate) fn walk_after_codestream_kept<'a>(
    rest: &'a [u8],
    from: usize,
    reports: bool,
    checks: bool,
    kept: &mut AfterWalk,
) -> AfterCodestream<'a> {
    if kept.from != from
        || kept.pos > rest.len()
        || kept.reports != reports
        || kept.checks != checks
        || kept.lent
    {
        *kept = AfterWalk {
            from,
            reports,
            checks,
            ..AfterWalk::default()
        };
    }
    // Each record ends at or before `pos`, which the reset above holds
    // within `rest`, so every slice is in.
    // The records go out with the walk's answer, and come back with
    // [`AfterWalk::give_back`]; a walk they do not come back to starts
    // again.
    let mut records = std::mem::take(&mut kept.boxes);
    kept.lent = true;
    let mut last = None;
    let mut open = false;
    let mut ended = false;
    let mut cut_header: &[u8] = &[];
    let fault = loop {
        let at = kept.pos;
        let rest = &rest[at..];
        let [a, b, c, d, t0, t1, t2, t3, ..] = *rest else {
            cut_header = rest;
            break None;
        };
        let lbox = u32::from_be_bytes([a, b, c, d]);
        let kind = [t0, t1, t2, t3];
        // OpenJPEG reads the length first, but a `jp2c` ends the walk
        // whatever it is.
        if &kind == b"jp2c" {
            ended = true;
            break None;
        }
        let (length, header) = match lbox {
            // OpenJPEG cannot hold a box over 2^32 bytes, and ends its walk
            // there with no error. So a box of length 0 is read only while
            // under 2^32 bytes follow, and more bytes can always take its
            // fault away. Past that, more bytes leave it past 2^32, so the
            // walk ends there for good.
            0 => match u32::try_from(rest.len()) {
                Ok(length) => (length, 8),
                Err(_) => {
                    ended = true;
                    break None;
                }
            },
            1 => match rest.get(8..16) {
                Some(&[0, 0, 0, 0, l0, l1, l2, l3]) => (u32::from_be_bytes([l0, l1, l2, l3]), 16),
                _ => {
                    // A nonzero byte in the high half makes `XLBox` 2^32
                    // or more whatever follows; a cut `XLBox` with none
                    // may still be read.
                    ended = rest
                        .get(8..12.min(rest.len()))
                        .is_some_and(|high| high.iter().any(|&b| b != 0));
                    break None;
                }
            },
            n => (n, 8),
        };
        if (length as usize) < header {
            let field = if lbox == 1 { "`XLBox`" } else { "length" };
            break Some(Error::file_format(format!(
                "box `{}` after the codestream has {field} {length}, shorter than its \
                 {header}-byte header",
                type_name(kind)
            )));
        }
        let Some(payload) = rest.get(header..length as usize) else {
            if READ_BY_OPENJPEG.contains(&&kind) {
                open = true;
                break Some(Error::file_format(format!(
                    "box `{}` after the codestream is {length} bytes but only {} remain in \
                     the file",
                    type_name(kind),
                    rest.len()
                )));
            }
            break None;
        };
        // The box's header is all the walk reads of it.
        #[cfg(test)]
        super::tests::AFTER_BYTES.with(|read| read.set(read.get() + header as u64));
        // A box of length 0 takes the rest of the input, so it is the last,
        // and it is held whatever its type, as `open` is of it. It grows
        // with the input, so the walk is not kept past it.
        open = lbox == 0;
        if open {
            last = Some(Jp2Box { kind, payload });
            break None;
        }
        // `length >= header >= 8`, so every step moves at least 8 bytes and
        // the walk ends.
        let record = (kind, at + header, at + length as usize);
        if reports && reported_after(kind, payload, kept.rreq_seen) {
            kept.rreq_seen |= &kind == b"rreq";
            records.push(record);
        }
        if checks && after::CHECKED.contains(&&kind) {
            kept.unchecked.push(record);
        }
        kept.pos = at + length as usize;
    };
    AfterCodestream {
        boxes: BoxList {
            rest,
            records,
            skipped: kept.skipped,
            last,
        },
        fault,
        open,
        ended,
        cut_header,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A record of a box past the walk's input is refused as an internal
    /// inconsistency, not left out of the boxes the metadata reports.
    #[test]
    fn a_record_past_the_walks_input_is_inconsistent() {
        let list = BoxList {
            rest: b"0123456789",
            records: vec![(*b"xml ", 2, 10), (*b"xml ", 4, 11)],
            skipped: 0,
            last: None,
        };
        let boxes: Vec<_> = list.iter().collect();
        assert!(matches!(&boxes[0], Ok(item) if item.payload == b"23456789"));
        assert!(
            matches!(&boxes[1], Err(Error::Inconsistent(_))),
            "{boxes:?}"
        );
        assert_eq!(list.last_kind(), None);
    }
}
