//! Where the codestream ends, and the boxes after it.
//!
//! OpenJPEG 2.5.0 does not use the `jp2c` box's length. It decodes the
//! codestream from the start of the box, and when the decode is done it walks
//! the boxes that follow from wherever the decoder stopped: just after `EOC`
//! when every tile-part has a length (`Psot`), the end of the file when the
//! last one runs to the end (`Psot = 0`). On that walk it runs its header box
//! readers again (`opj_jp2_end_decompress`), so a malformed header box after
//! the codestream fails the decode. [`codestream_end_from`] finds the same
//! place from the tile-part lengths, and [`check`] runs the same readers, in
//! the same state:
//!
//! - `ihdr` is ignored, whatever its length.
//! - `jP  ` and `ftyp` are errors: each must come first or second.
//! - A `jp2h` must hold an `ihdr`, and its children are read like the boxes
//!   below.
//! - A `colr` under 3 bytes is an error. Once a `colr` with `METH` 1 or 2 has
//!   been read (in the header or after the codestream), later ones are
//!   ignored; before that, a `METH` 1 box under 7 bytes or a `METH` 2 box
//!   with no profile is an error. A `colr` read here never changes the
//!   decoded image's color space: OpenJPEG has set it already.
//! - A `bpcc` must hold `ihdr.NC` bytes.
//! - A `pclr` is an error if a palette is still held, and is otherwise
//!   checked like one in the header. OpenJPEG drops a header palette with no
//!   `cmap` when it decodes, and keeps one that was applied or skipped.
//! - A `cmap` needs a held palette with no `cmap` yet, and `4 * NPC` bytes.
//! - A `cdef` is an error if one is still held, and is otherwise checked like
//!   one in the header (its layout only). OpenJPEG drops the header's `cdef`
//!   once it is applied, and keeps it when it skips it (the raw channels).
//!
//! Nothing read here is applied to the image.

use super::boxes::{AfterCodestream, AfterWalk, Boxes, Jp2Box};
use super::{BoxFault, Jp2File, Jp2Header};
use super::{channels, color, palette};
use crate::codestream::markers::marker::{EOC, SOC, SOD, SOT, has_segment, is_marker};
use crate::{Error, Result};

/// The fewest bytes a tile-part can span: `SOT` and its 10-byte segment,
/// then `SOD`.
const MIN_TILE_PART: u32 = 14;

/// Where a codestream ends, as OpenJPEG's decoder leaves its stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum End {
    /// Just after the `EOC` marker at this offset minus 2: every tile-part
    /// has a length, and the last is followed by `EOC`.
    At(usize),
    /// A tile-part with `Psot = 0`, of the tile with this index (`Isot`),
    /// runs to the end of the file.
    OpenLastPart(u16),
    /// The main header or the tile-part chain is cut short: the codestream
    /// parser rejects it, or `read_header` reads only its header. More bytes
    /// can take the walk on.
    Unknown,
    /// The main header or the tile-part chain is broken on bytes the input
    /// holds: a marker or length no codestream has there, or a `Psot` that
    /// steps to a marker that is neither `SOT` nor `EOC`, or to the input's
    /// last byte where that byte is not `0xFF`. The walk reads
    /// those bytes the same whatever follows, so no byte appended to the
    /// input finds the end.
    Broken,
}

/// Where [`codestream_end_from`] stopped, to go on from on a longer input that
/// starts with the same bytes ([`codestream_end_from`]). Each step reads
/// only bytes before the end of the input it was taken on, so on such an
/// input the walk goes through the same steps to the same place. A walk
/// that found an end or a fault stopped at the step that found it, which
/// reads the same bytes again, so going on from there gives the same
/// answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct EndWalk {
    /// The offset of the next marker to read: `SOC` at 0, then a marker of
    /// the main header, or an `SOT` once [`Self::tile_parts`] is set.
    at: usize,
    /// Whether the walk is past the main header, among the tile-parts.
    tile_parts: bool,
}

impl EndWalk {
    /// Whether the walk, gone on with on `codestream`, which extends the
    /// input it stopped on, still finds no end or fault there
    /// ([`End::Unknown`]). It is left where it stops.
    pub(crate) fn still_cut(&mut self, codestream: &[u8]) -> bool {
        codestream_end_from(codestream, self) == End::Unknown
    }

    /// A walk of the tile-parts alone, from the `SOT` at `at`: the main
    /// header before it is taken as read.
    pub(crate) fn tile_parts_from(at: usize) -> Self {
        EndWalk {
            at,
            tile_parts: true,
        }
    }

    /// Where the walk, gone on with on `codestream`, which extends the
    /// input it stopped on, finds that the codestream ends at its `EOC`
    /// ([`End::At`]), if it does. It is left where it stops.
    pub(crate) fn closes_at(&mut self, codestream: &[u8]) -> Option<usize> {
        match codestream_end_from(codestream, self) {
            End::At(end) => Some(end),
            _ => None,
        }
    }
}

/// [`codestream_end_from`] from the start of `bytes`.
#[cfg(test)]
pub(crate) fn codestream_end(bytes: &[u8]) -> End {
    codestream_end_from(bytes, &mut EndWalk::default())
}

/// Find where the codestream at the start of `bytes` ends by stepping over
/// the main header's marker segments and then the tile-parts by their
/// `Psot`, going on from `walk`, where a walk of a no longer input that
/// `bytes` extend stopped. This reads only marker and segment lengths; the
/// codestream parser checks the rest. Each step moves at least 2 bytes, so
/// the walk is linear in the input. `walk` is left at the step this walk
/// stopped at: where it gives [`End::Unknown`], the step that needs more
/// bytes, and otherwise the step that found the end or the fault, which
/// finds it again on any input that extends `bytes` ([`EndWalk`]).
pub(crate) fn codestream_end_from(bytes: &[u8], walk: &mut EndWalk) -> End {
    let marker = |at: usize| {
        bytes
            .get(at..at.checked_add(2)?)
            .map(|b| u16::from_be_bytes([b[0], b[1]]))
    };
    if walk.at == 0 {
        match marker(0) {
            Some(SOC) => walk.at = 2,
            Some(_) => return End::Broken,
            None => return End::Unknown,
        }
    }
    // The main header is stepped through as the codestream parser walks it:
    // `SOC`, `SOD`, `EOC` and a code that is no marker are refused there on
    // their two bytes, and a marker with no segment (`EPH` and the reserved
    // `0xFF30..=0xFF3F`) is two bytes long.
    while !walk.tile_parts {
        let at = walk.at;
        match marker(at) {
            Some(SOT) => walk.tile_parts = true,
            Some(SOC | SOD | EOC) => return End::Broken,
            Some(code) if !is_marker(code) => return End::Broken,
            Some(code) if !has_segment(code) => walk.at = stepped(at, at + 2, bytes),
            Some(_) => match marker(at + 2) {
                Some(length) if length >= 2 => {
                    walk.at = stepped(at, at + 2 + usize::from(length), bytes);
                }
                Some(_) => return End::Broken,
                None => return End::Unknown,
            },
            None => return End::Unknown,
        }
    }
    loop {
        let at = walk.at;
        let Some(&[p0, p1, p2, p3]) = at.checked_add(6).and_then(|from| bytes.get(from..from + 4))
        else {
            return End::Unknown;
        };
        let psot = u32::from_be_bytes([p0, p1, p2, p3]);
        if psot == 0 {
            let isot = u16::from_be_bytes([bytes[at + 4], bytes[at + 5]]);
            return End::OpenLastPart(isot);
        }
        if psot < MIN_TILE_PART {
            return End::Broken;
        }
        // A step past the address space reaches no byte of any input.
        let Some(end) = usize::try_from(psot)
            .ok()
            .and_then(|psot| at.checked_add(psot))
        else {
            return End::Broken;
        };
        match marker(end) {
            Some(EOC) => return End::At(end + 2),
            Some(SOT) => walk.at = stepped(at, end, bytes),
            Some(_) => return End::Broken,
            // One byte in that is not `0xFF` starts no marker, whatever
            // byte follows it.
            None if bytes.get(end).is_some_and(|&byte| byte != 0xFF) => return End::Broken,
            None => return End::Unknown,
        }
    }
}

/// A step of [`codestream_end_from`] from `at` to `to`, which tests count, as
/// far as `bytes` go.
fn stepped(at: usize, to: usize, bytes: &[u8]) -> usize {
    #[cfg(test)]
    super::tests::AFTER_BYTES.with(|read| {
        let span = to.min(bytes.len()).saturating_sub(at) as u64;
        read.set(read.get() + span);
    });
    #[cfg(not(test))]
    let _ = (at, bytes);
    to
}

/// What OpenJPEG still holds when it walks the boxes after the codestream,
/// updated as the walk reads them.
#[derive(Debug, Clone)]
#[cfg_attr(test, derive(PartialEq))]
struct State {
    /// `ihdr.NC`, which a `bpcc` must match.
    components: usize,
    /// Whether a `colr` with `METH` 1 or 2 has been read.
    has_color: bool,
    /// The held palette's column count (`NPC`), if one is held.
    palette: Option<usize>,
    /// Whether the held palette has its `cmap`.
    mapped: bool,
    /// Whether a `cdef` is held.
    channel_definitions: bool,
}

impl State {
    /// The state after the decode, from the header boxes and whether the
    /// palette and channel definitions were skipped (`raw_channels`).
    fn after_decode(header: &Jp2Header<'_>, raw_channels: bool) -> Self {
        let mapped = !header.cmap().is_empty();
        // The header's boxes have passed their checks, so the first `pclr`
        // parses; a palette with no `cmap` is dropped unless it was skipped.
        let palette = header
            .pclr()
            .first()
            .and_then(|pclr| pclr.get(2))
            .filter(|_| mapped || raw_channels)
            .map(|&npc| usize::from(npc));
        State {
            components: usize::from(header.ihdr.components),
            has_color: header
                .colr()
                .iter()
                .any(|colr| matches!(colr.first(), Some(1 | 2))),
            mapped: palette.is_some() && mapped,
            palette,
            channel_definitions: raw_channels && !header.cdef().is_empty(),
        }
    }

    /// Read one box as OpenJPEG's handler for its type does; other types are
    /// ignored. Each type read here is in [`CHECKED`], and, where a last box
    /// of length 0 keeps passing, in [`KEEPS_PASSING`].
    fn read(&mut self, item: &Jp2Box<'_>) -> Result<()> {
        let payload = item.payload;
        match &item.kind {
            b"colr" => {
                if payload.len() < 3 {
                    return Err(fault(format!(
                        "a `colr` box holds {} bytes; it needs at least 3",
                        payload.len()
                    )));
                }
                if !self.has_color {
                    self.has_color = color::is_usable(payload).map_err(context)?;
                }
            }
            b"bpcc" => {
                if payload.len() != self.components {
                    return Err(fault(format!(
                        "a `bpcc` box holds {} bytes; it needs one per component ({})",
                        payload.len(),
                        self.components
                    )));
                }
            }
            b"pclr" => {
                if self.palette.is_some() {
                    return Err(fault("the file has a second `pclr` box"));
                }
                let columns = palette::Palette::parse(payload)
                    .map_err(context)?
                    .columns()
                    .len();
                self.palette = Some(columns);
                self.mapped = false;
            }
            b"cmap" => {
                let Some(columns) = self.palette else {
                    return Err(fault(
                        "the file has a `cmap` box with no `pclr` box before it",
                    ));
                };
                if self.mapped {
                    return Err(fault("the file has a second `cmap` box"));
                }
                palette::parse_cmap(payload, columns).map_err(context)?;
                self.mapped = true;
            }
            b"cdef" => {
                if self.channel_definitions {
                    return Err(fault("the file has a second `cdef` box"));
                }
                channels::check_layout(payload).map_err(context)?;
                self.channel_definitions = true;
            }
            _ => {}
        }
        Ok(())
    }
}

/// A box fault after the codestream.
fn fault(message: impl core::fmt::Display) -> Error {
    Error::file_format(format!("after the codestream, {message}"))
}

/// Mark a box reader's error as found after the codestream.
fn context(error: Error) -> Error {
    match error {
        Error::FileFormat(message) => fault(message),
        other => other,
    }
}

/// Read the boxes after the codestream as OpenJPEG does once it has decoded
/// it, if its walk reaches them ([`Jp2File::after_read`]). `raw_channels` is
/// whether the palette and channel definitions were skipped, which decides
/// what OpenJPEG still holds. The walk's length fault, if any, comes after
/// every box it walked. The parse read the boxes as it walked them
/// ([`fold`]).
///
/// A fault is open ([`BoxFault::open`]) where the input ends inside the box
/// at fault: the walk's fault of a box that runs past the end, or a fault in
/// the last box when it has length 0. The boxes before it are whole and read
/// the same whatever follows, so every other fault is final.
pub(crate) fn check(file: &Jp2File<'_>, raw_channels: bool) -> core::result::Result<(), BoxFault> {
    if !file.after_read {
        return Ok(());
    }
    match &file.after_checked.0[usize::from(raw_channels)] {
        // The whole boxes came first, and a fault among them is final.
        Err(Fault::Whole(error)) => {
            return Err(BoxFault {
                error: error.clone(),
                open: false,
            });
        }
        Err(Fault::Last(error)) => {
            return Err(BoxFault {
                error: error.clone(),
                open: file.after_open && file.after_fault.is_none(),
            });
        }
        Ok(()) => {}
    }
    match &file.after_fault {
        Some(error) => Err(BoxFault {
            error: error.clone(),
            open: file.after_open,
        }),
        None => Ok(()),
    }
}

/// What [`check_box`] gives on the boxes after the codestream, but for the
/// walk's length fault: the first fault, among the whole boxes or in the
/// last box when it has length 0. One for each value of `raw_channels`,
/// off then on. A decoder's `raw_channels` is fixed when it is made, so one
/// slot is never read; both are kept so that a change of that option needs
/// no new walk.
#[derive(Debug, Clone)]
pub(crate) struct Checked([core::result::Result<(), Fault>; 2]);

/// A fault [`fold`] found.
#[derive(Debug, Clone)]
enum Fault {
    /// Of a whole box, which no byte appended changes.
    Whole(Error),
    /// Of the last box, of length 0, which runs to the end of the input.
    Last(Error),
}

/// What [`check_box`] gives on the whole boxes after the codestream that
/// [`fold`] has read, in file order, from the state after the decode: the
/// state it leaves, or the first fault. One for each value of
/// `raw_channels`, as in [`Checked`].
#[derive(Debug, Clone)]
pub(crate) struct Folded([Result<State>; 2]);

/// The types of a last box of length 0 whose pass [`fold`] keeps: a box of
/// one of them that [`check_box`] passes, it passes with any bytes
/// appended, in the same state. Each reader reads a head of the box whose
/// length its first bytes or the state fix, and ignores the bytes after
/// it: the method, then 4 bytes for an enumerated color space or 1 of a
/// profile; `NE`, `NPC`, the `Bi` bytes and the entries; `4 * NPC` bytes;
/// `N` and `6 * N` bytes. A `bpcc` is not among them, as it must hold
/// `ihdr.NC` bytes exactly. A `jp2h` is read on from its last whole child
/// instead, and every other type is passed or refused on its type alone.
const KEEPS_PASSING: [&[u8; 4]; 4] = [b"colr", b"pclr", b"cmap", b"cdef"];

/// What [`fold`] keeps of its read of the last box after the codestream, of
/// length 0, so that the next call reads only what was fed since: of a
/// `jp2h`, where its walk of the children stopped, and of a type in
/// [`KEEPS_PASSING`], whether it passed. The box runs to the end of the
/// input, so a longer input holds the same box with more bytes, and the
/// walk after the codestream never goes past it. The walk keeps this for
/// the box at one offset ([`AfterWalk::open`]), and drops it with the rest
/// of the walk.
#[derive(Debug)]
pub(crate) struct OpenRead {
    /// Where the box starts, from where the walk starts, and its type.
    at: usize,
    kind: [u8; 4],
    /// The length of the box's contents when it was last read. A shorter
    /// box starts the read again.
    len: usize,
    /// For a `jp2h`, the walk of its children so far.
    children: Children,
    /// For each value of `raw_channels`: the state before the box, from
    /// [`Folded`], and for a `jp2h`, after its whole children before
    /// `children.pos`; or the first fault, a whole box's or a whole
    /// child's.
    states: [Result<State>; 2],
    /// For each value of `raw_channels`, whether a box of a type in
    /// [`KEEPS_PASSING`] passed.
    passed: [bool; 2],
}

/// A walk of the children of a `jp2h` after the codestream, kept past the
/// last whole one ([`Children::read`]).
#[derive(Debug, Clone, Copy, Default)]
struct Children {
    /// Where the next child starts in the box's contents.
    pos: usize,
    /// Whether an `ihdr` is among the children before `pos`.
    has_ihdr: bool,
}

impl Children {
    /// Read the children of the `jp2h` contents `payload` from `pos` into
    /// each state of `states` that has no fault yet, as OpenJPEG's reader
    /// does, and step past each whole one. A whole child reads the same in
    /// any longer `payload`, so the walk is kept past it. Returns the fault
    /// of the child the walk stops at, if it stops at one: a child shorter
    /// than its header, of length 0, or cut short. The next call reads that
    /// one again. Where every state has a fault, nothing is read.
    fn read(&mut self, payload: &[u8], states: &mut [Result<State>]) -> Option<Error> {
        if !states.iter().any(Result::is_ok) {
            return None;
        }
        let rest = payload.get(self.pos..).unwrap_or_default();
        let mut children = Boxes::children(rest, "a `jp2h` box after the codestream");
        let mut stop = None;
        for child in children.by_ref() {
            match child {
                Ok(child) if &child.kind == b"ihdr" => self.has_ihdr = true,
                Ok(child) => {
                    for slot in states.iter_mut() {
                        if let Ok(state) = slot {
                            if let Err(error) = state.read(&child) {
                                *slot = Err(error);
                            }
                        }
                    }
                }
                Err(error) => stop = Some(error),
            }
        }
        self.pos += children.pos();
        stop
    }

    /// What the read of the `jp2h` gives for `state`, where
    /// [`Children::read`] stopped with `stop`: the first fault of a whole
    /// child, that of the child it stopped at, or no `ihdr` among them.
    fn result(&self, state: &Result<State>, stop: Option<&Error>) -> Result<()> {
        match (state, stop) {
            (Err(error), _) | (Ok(_), Some(error)) => Err(error.clone()),
            (Ok(_), None) if !self.has_ihdr => Err(fault("a `jp2h` box has no `ihdr` box")),
            (Ok(_), None) => Ok(()),
        }
    }
}

/// Read the whole boxes after the codestream that [`check`] reads, which
/// the walk `walk` has stepped over since the last call
/// ([`AfterWalk::unchecked`]), into what it keeps of them
/// ([`AfterWalk::checked`]), then `last`, the last box walked when it has
/// length 0, and give what [`check`] gives on them. `rest` is the walk's
/// input and `header` the file's header boxes. The walk is kept for one
/// `jp2c` box at one offset (see [`super::Walks`]), so the header boxes
/// before it are the same on every call. Each whole box is read once over
/// the calls, and holds no memory after. The last box is read on from
/// where the last call stopped ([`OpenRead`]).
///
/// The walk records only boxes within its input: a record past it is
/// [`Error::Inconsistent`].
pub(crate) fn fold(
    header: &Jp2Header<'_>,
    rest: &[u8],
    last: Option<Jp2Box<'_>>,
    walk: &mut AfterWalk,
) -> Result<Checked> {
    let at = walk.next_box();
    let folded = walk.checked.get_or_insert_with(|| {
        Folded([false, true].map(|raw| Ok(State::after_decode(header, raw))))
    });
    // Taken, so that the list's room goes with it.
    for (kind, start, end) in std::mem::take(&mut walk.unchecked) {
        let payload = rest
            .get(start..end)
            .ok_or_else(|| Error::inconsistent("a record past the walk's input"))?;
        let item = Jp2Box { kind, payload };
        for slot in &mut folded.0 {
            if let Ok(state) = slot {
                if let Err(error) = check_box(state, &item) {
                    *slot = Err(error);
                }
            }
        }
    }
    let last = match last {
        Some(item) => read_last(folded, &item, at, &mut walk.open),
        None => {
            // Memory hygiene only: a kept read is used only for a last box
            // at its offset and of its type ([`read_last`]), so no answer
            // depends on dropping it here.
            walk.open = None;
            [Ok(()), Ok(())]
        }
    };
    let folded = &folded.0;
    Ok(Checked(core::array::from_fn(|raw| {
        match (&folded[raw], &last[raw]) {
            (Err(error), _) => Err(Fault::Whole(error.clone())),
            (Ok(_), Err(error)) => Err(Fault::Last(error.clone())),
            (Ok(_), Ok(())) => Ok(()),
        }
    })))
}

/// What [`check_box`] gives on `item`, the last box after the codestream,
/// of length 0, starting at `at` from where the walk starts, for each value
/// of `raw_channels`, from the states `folded` holds. It goes on from what
/// `kept` holds of a read of the same box on a no longer input, and keeps
/// what this read finds ([`OpenRead`]). Where `folded` holds a fault, the
/// box is not read for that slot.
fn read_last(
    folded: &Folded,
    item: &Jp2Box<'_>,
    at: usize,
    kept: &mut Option<OpenRead>,
) -> [Result<()>; 2] {
    let open = match kept {
        Some(open) if open.at == at && open.kind == item.kind && open.len <= item.payload.len() => {
            open
        }
        _ => kept.insert(OpenRead {
            at,
            kind: item.kind,
            len: 0,
            children: Children::default(),
            states: folded.0.clone(),
            passed: [false; 2],
        }),
    };
    open.len = item.payload.len();
    if &item.kind == b"jp2h" {
        let stop = open.children.read(item.payload, &mut open.states);
        return core::array::from_fn(|raw| open.children.result(&open.states[raw], stop.as_ref()));
    }
    core::array::from_fn(|raw| {
        let Ok(state) = &open.states[raw] else {
            return Ok(());
        };
        if open.passed[raw] {
            return Ok(());
        }
        let read = check_box(&mut state.clone(), item);
        open.passed[raw] = read.is_ok() && KEEPS_PASSING.contains(&&item.kind);
        read
    })
}

/// The top-level types [`check_box`] reads after the codestream: those it
/// judges on their type, `jp2h`, and the `jp2h` children it reads at the
/// top level ([`State::read`]). It takes every other type, `ihdr` included,
/// whatever the box holds and whatever came before it.
///
/// A type added here, or to [`State::read`], that a last box of length 0
/// keeps passing in should go in [`KEEPS_PASSING`] too. Left out, it is
/// still read right, but read again on each call, which can take a call
/// past the 258 bytes the `IncrementalDecoder::header` rustdoc states;
/// `a_box_whose_pass_is_kept_keeps_passing_with_bytes_more` fails then.
pub(crate) const CHECKED: [&[u8; 4]; 8] = [
    b"jP  ", b"ftyp", b"jp2h", b"colr", b"bpcc", b"pclr", b"cmap", b"cdef",
];

/// Whether no byte appended to the input changes what [`check`] gives on
/// the walk after the codestream `after`, once OpenJPEG reads it:
///
/// - the walk stopped for good on bytes in ([`AfterCodestream::ended`]),
///   a box of length 0 with 2^32 bytes or more from its start among them:
///   the walk ends before it with no fault, and more bytes keep it so;
/// - or it ends on a box of length 0, under 2^32 bytes from its start, of
///   a type [`check_box`] does not read ([`CHECKED`]), such as `xml `. That
///   box runs to the end of the input, so no box follows it whatever is
///   appended. While it stays under 2^32 bytes, the walk takes it and
///   [`check`] passes it; from 2^32 on, the walk ends before it as above.
///   Either way [`check`] reads the same whole boxes before it, in the same
///   state;
/// - or the input ends inside the header of such a box: its `LBox` is 0,
///   and the bytes of its type so far start no type [`check_box`] reads
///   ([`AfterCodestream::cut_header`]). Whatever its type turns out to be,
///   it is one of those boxes: it is not a `jp2c` either, as every start of
///   that type starts `jp2h` too.
///
/// Under 2^32 bytes, a box of length 0 of a type [`check_box`] reads can
/// still change the answer: its contents grow (a `colr`, a `jp2h`), and
/// from 2^32 bytes on it is skipped, which takes away a fault of its type
/// alone (an `ftyp`, a second `pclr`).
pub(crate) fn settled(after: &AfterCodestream<'_>) -> bool {
    let open_last = after.open && after.fault.is_none();
    after.ended
        || (open_last
            && after
                .boxes
                .last_kind()
                .is_some_and(|kind| !CHECKED.contains(&&kind)))
        || unchecked_cut_header(after.cut_header)
}

/// Whether `cut`, a box header the input ends inside, is that of a box of
/// length 0 whose type, whatever bytes follow, is not one [`check_box`]
/// reads. Its `LBox` must be in: a cut one can still turn out 1 (an
/// `XLBox`), or a length with boxes after it. With no byte of the type in,
/// it can still be any.
fn unchecked_cut_header(cut: &[u8]) -> bool {
    match cut.split_first_chunk::<4>() {
        Some((&[0, 0, 0, 0], kind)) => !CHECKED.iter().any(|checked| checked.starts_with(kind)),
        _ => false,
    }
}

/// Whether, on a walk after the codestream `after` that is not [`settled`],
/// [`check`] gives what it gives now whatever bytes are appended, where it
/// passes now: the walk ends on a `colr` of length 0, under 2^32 bytes from
/// its start. That box runs to the end of the input, so no box follows it.
/// While it stays under 2^32 bytes, [`check`] reads it, and a `colr` it
/// passes it passes with more bytes: it needs 3, and whether it passes
/// depends only on its first bytes, the method and, for `METH` 2, a
/// profile that is not empty. From 2^32 on, the walk ends before it,
/// with no fault.
/// Either way [`check`] reads the same whole boxes before it.
///
/// That a passing `colr` keeps passing depends on [`check`] reading nothing
/// of it but the method, the length of an enumerated color space and
/// whether a profile is empty ([`color::is_usable`]), and not copying the
/// profile. A rule on the profile's size would break it. OpenJPEG 2.5's
/// `opj_jp2_read_colr` casts the box's data length to `OPJ_INT32` before
/// taking 3 from it, so it fails a `METH` 2 profile of 2^31 bytes or more.
/// This decoder does not copy that rule. Such a box sits in the band from
/// 2^31 to 2^32 bytes, where the walk still takes a box of length 0.
///
/// The other types [`check`] reads can turn at fault as they grow: a
/// `bpcc` holds one byte for each component, and a `jp2h` can take a child
/// at fault.
pub(crate) fn passes_on(after: &AfterCodestream<'_>) -> bool {
    after.open
        && after.fault.is_none()
        && after.boxes.last_kind().is_some_and(|kind| &kind == b"colr")
}

/// Read one top-level box after the codestream.
fn check_box(state: &mut State, item: &Jp2Box<'_>) -> Result<()> {
    match &item.kind {
        b"jP  " => Err(fault(
            "the file has a signature box, which must be the first box",
        )),
        b"ftyp" => Err(fault(
            "the file has an `ftyp` box, which must be the second box",
        )),
        b"ihdr" => Ok(()),
        b"jp2h" => {
            let mut children = Children::default();
            let mut states = [Ok(state.clone())];
            let stop = children.read(item.payload, &mut states);
            let read = children.result(&states[0], stop.as_ref());
            if let [Ok(after)] = states {
                *state = after;
            }
            read
        }
        _ => state.read(item),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jp2::boxes::READ_BY_OPENJPEG;

    /// The states [`check_box`] can meet: nothing held, and a palette with
    /// its `cmap`, a `colr` and a `cdef` all held.
    fn states() -> [State; 2] {
        let empty = State {
            components: 1,
            has_color: false,
            palette: None,
            mapped: false,
            channel_definitions: false,
        };
        let full = State {
            components: 3,
            has_color: true,
            palette: Some(1),
            mapped: true,
            channel_definitions: true,
        };
        [empty, full]
    }

    /// Payloads of each shape a reader tells apart: empty, too short for
    /// any, a `colr` of `METH` 1, a `pclr`, a `cmap`, a `cdef`, and junk.
    const PAYLOADS: [&[u8]; 7] = [
        &[],
        &[1, 0],
        &[1, 0, 0, 0, 0, 0, 17],
        &[0, 1, 1, 7, 0],
        &[0, 0, 1, 0],
        &[0, 1, 0, 0, 0, 0, 0, 1],
        &[0xFF; 24],
    ];

    /// [`check_box`] passes a box of each type outside [`CHECKED`], whatever
    /// it holds and in either state, and leaves the state as it was, so
    /// [`settled`] is right to take a box of length 0 of such a type as
    /// final. Each type in [`CHECKED`] is at fault on some payload in some
    /// state, so none is there for nothing, and [`CHECKED`] is every type
    /// OpenJPEG reads but `ihdr`.
    #[test]
    fn check_box_reads_the_checked_types_alone() {
        let unread = [
            *b"ihdr", *b"xml ", *b"uuid", *b"jp2i", *b"res ", *b"uinf", *b"rreq", *b"free",
            *b"jp2c", *b"res\0",
        ];
        for kind in CHECKED.iter().map(|kind| **kind).chain(unread) {
            let checked = CHECKED.contains(&&kind);
            let mut faults = false;
            for start in states() {
                for payload in PAYLOADS {
                    let mut state = start.clone();
                    let read = check_box(&mut state, &Jp2Box { kind, payload });
                    faults |= read.is_err();
                    if !checked {
                        assert!(read.is_ok(), "{kind:?}, {payload:?}");
                        assert_eq!(state, start, "{kind:?}, {payload:?}");
                    }
                }
            }
            assert_eq!(faults, checked, "{kind:?}");
        }
        let read: Vec<_> = READ_BY_OPENJPEG
            .iter()
            .filter(|kind| **kind != b"ihdr")
            .collect();
        assert_eq!(read, CHECKED.iter().collect::<Vec<_>>());
    }

    /// The `colr` read as it was before it stopped copying the profile:
    /// the original `parse_usable` for a box with nothing held yet. Returns
    /// the fault as text, or whether a `colr` is held after the box.
    fn old_colr(has_color: bool, payload: &[u8]) -> core::result::Result<bool, String> {
        fn old_parse(payload: &[u8]) -> Result<Option<Vec<u8>>> {
            let rest = &payload[3..];
            match payload[0] {
                1 => {
                    let Some(&[_, _, _, _]) = rest.first_chunk::<4>() else {
                        return Err(Error::file_format(format!(
                            "a `colr` box with `METH` 1 holds {} bytes; it needs 7 for the \
                             enumerated color space",
                            payload.len()
                        )));
                    };
                    Ok(Some(Vec::new()))
                }
                2 => {
                    if rest.is_empty() {
                        return Err(Error::file_format(
                            "a `colr` box with `METH` 2 holds no ICC profile",
                        ));
                    }
                    Ok(Some(rest.to_vec()))
                }
                _ => Ok(None),
            }
        }
        if payload.len() < 3 {
            return Err(format!(
                "{:?}",
                fault(format!(
                    "a `colr` box holds {} bytes; it needs at least 3",
                    payload.len()
                ))
            ));
        }
        if has_color {
            return Ok(true);
        }
        old_parse(payload)
            .map(|parsed| parsed.is_some())
            .map_err(|error| format!("{:?}", context(error)))
    }

    /// For every `colr` body of each `METH` and of 0 to 11 bytes, with and
    /// without an earlier `colr` taken, the walk after the codestream
    /// accepts and refuses as the copying read did, with the same fault and
    /// the same state after.
    #[test]
    fn colr_after_the_codestream_reads_as_it_did_with_the_profile_copied() {
        let [empty, _] = states();
        let mut shapes = 0;
        for method in [0u8, 1, 2, 3, 4, 255] {
            for length in 0..12usize {
                for fill in [0u8, 16, 0xFF] {
                    let mut payload = vec![fill; length];
                    if let Some(first) = payload.first_mut() {
                        *first = method;
                    }
                    for has_color in [false, true] {
                        let mut state = State {
                            has_color,
                            ..empty.clone()
                        };
                        let item = Jp2Box {
                            kind: *b"colr",
                            payload: &payload,
                        };
                        let new = state
                            .read(&item)
                            .map(|()| state.has_color)
                            .map_err(|error| format!("{error:?}"));
                        let old = old_colr(has_color, &payload);
                        assert_eq!(new, old, "METH {method}, {payload:?}, held {has_color}");
                        shapes += 1;
                    }
                }
            }
        }
        assert_eq!(shapes, 6 * 12 * 3 * 2);
    }

    /// Whatever bytes follow a `colr` the after-codestream read passes, it
    /// passes, with the same result, under both held states: the claim
    /// [`passes_on`] rests on. Driven through [`State::read`], on bodies
    /// filled with four bytes, every one-byte suffix and fixed pseudo-random
    /// tails up to 70,000 bytes.
    #[test]
    fn a_colr_after_the_codestream_that_passes_keeps_passing_with_bytes_more() {
        let [empty, _] = states();
        let read = |has_color: bool, payload: &[u8]| {
            let mut state = State {
                has_color,
                ..empty.clone()
            };
            let item = Jp2Box {
                kind: *b"colr",
                payload,
            };
            state.read(&item).map(|()| state.clone())
        };
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 24) as u8
        };
        let tail: Vec<u8> = (0..70_000).map(|_| next()).collect();
        let mut usable = 0;
        for method in [0u8, 1, 2, 3, 255] {
            for length in 3..12usize {
                for fill in [0u8, 0x11, 0x80, 0xFF] {
                    let mut payload = vec![fill; length];
                    payload[0] = method;
                    for has_color in [false, true] {
                        let Ok(before) = read(has_color, &payload) else {
                            continue;
                        };
                        if !has_color && matches!(method, 1 | 2) {
                            usable += 1;
                        }
                        let mut extras: Vec<Vec<u8>> = (0..=255u8).map(|b| vec![b]).collect();
                        for n in [2usize, 17, 64, 300, 4096, 70_000] {
                            extras.push(tail[..n].to_vec());
                        }
                        for extra in &extras {
                            let longer = [payload.as_slice(), extra].concat();
                            assert_eq!(
                                read(has_color, &longer).as_ref().ok(),
                                Some(&before),
                                "METH {method}, len {length}, fill {fill}, +{} bytes, held {has_color}",
                                extra.len()
                            );
                        }
                    }
                }
            }
        }
        assert!(
            usable >= 4 * 9,
            "METH 1/2 bases that pass with nothing held: {usable}"
        );
    }

    /// A box of a type in [`KEEPS_PASSING`] that [`check_box`] passes, it
    /// passes with bytes appended, leaving the same state: the claim
    /// [`fold`] keeps the pass of a last box of length 0 on. Each payload of
    /// [`PAYLOADS`] and a whole box of each type, in the states of
    /// [`states`] and with a palette held that has no `cmap` yet, with
    /// every one-byte suffix and longer ones. Every type of [`CHECKED`] is
    /// tried, so one that keeps passing must be in [`KEEPS_PASSING`], and
    /// one that does not, such as a `bpcc`, must not. A `jp2h` is read on
    /// from its last whole child instead, and a `jP  ` or `ftyp` is refused
    /// on its type alone, so no payload of those passes.
    #[test]
    fn a_box_whose_pass_is_kept_keeps_passing_with_bytes_more() {
        let [empty, full] = states();
        let unmapped = State {
            mapped: false,
            channel_definitions: false,
            ..full.clone()
        };
        let whole: [&[u8]; 5] = [
            &[7],
            &[0, 2, 1, 7, 0, 255],
            &[0, 0, 1, 0],
            &[0, 1, 0, 0, 0, 0, 0, 1],
            &[2, 0, 0, 1],
        ];
        let mut extras: Vec<Vec<u8>> = (0..=255u8).map(|b| vec![b]).collect();
        extras.extend([vec![0; 7], vec![0xFF; 300], vec![1; 5000]]);
        let mut tried = Vec::new();
        for kind in CHECKED.iter().map(|kind| **kind) {
            if &kind == b"jp2h" {
                continue;
            }
            let mut kept = true;
            let mut passing = 0;
            for start in [empty.clone(), full.clone(), unmapped.clone()] {
                for payload in PAYLOADS.iter().chain(&whole) {
                    let mut before = start.clone();
                    if check_box(&mut before, &Jp2Box { kind, payload }).is_err() {
                        continue;
                    }
                    passing += 1;
                    for extra in &extras {
                        let longer = [payload, extra.as_slice()].concat();
                        let mut after = start.clone();
                        let read = check_box(
                            &mut after,
                            &Jp2Box {
                                kind,
                                payload: &longer,
                            },
                        );
                        kept &= read.is_ok() && after == before;
                    }
                }
            }
            if passing == 0 {
                assert!(
                    [b"jP  ", b"ftyp"].contains(&&kind),
                    "{kind:?}: no payload passes"
                );
                continue;
            }
            assert_eq!(kept, KEEPS_PASSING.contains(&&kind), "{kind:?}");
            tried.push(kind);
        }
        assert_eq!(tried, [*b"colr", *b"bpcc", *b"pclr", *b"cmap", *b"cdef"]);
    }

    /// [`read_last`] on a last box of length 0, cut at each length in
    /// turn and going on from what it kept on the shorter cuts, gives on
    /// each what a read with nothing kept gives: the same fault or pass in
    /// each slot. The box is of each type [`check_box`] reads and of one it
    /// does not, and the children of the `jp2h` of every shape the walk of
    /// them tells apart: whole and passing, whole and at fault, of an
    /// `XLBox`, of length 0, shorter than their header, and running past
    /// the box. The slots start from every pair of [`states`], a palette
    /// held with no `cmap` yet, and a fault. The cuts are a byte apart, 3
    /// and 7 bytes apart.
    ///
    /// Through `IncrementalDecoder::header`, what this read gives shows
    /// only for a `colr` ([`passes_on`]): a box of another type that can
    /// still turn at fault holds every error of the tile-parts either way.
    /// So the read is checked here.
    #[test]
    fn the_read_of_a_last_box_goes_on_from_where_it_stopped() {
        let [empty, full] = states();
        let unmapped = State {
            mapped: false,
            channel_definitions: false,
            ..full.clone()
        };
        let child = |kind: &[u8; 4], payload: &[u8]| {
            let length = u32::try_from(8 + payload.len()).unwrap();
            [&length.to_be_bytes()[..], kind, payload].concat()
        };
        let ihdr = child(b"ihdr", &[0; 14]);
        let free = child(b"free", b"pad");
        let colr = child(b"colr", &[1, 0, 0, 0, 0, 0, 17]);
        let pclr = child(b"pclr", &[0, 2, 1, 7, 0, 255]);
        let cmap = child(b"cmap", &[0, 0, 1, 0]);
        let cdef = child(b"cdef", &[0, 1, 0, 0, 0, 0, 0, 1]);
        let xl = [
            &[0, 0, 0, 1][..],
            b"free",
            &[0, 0, 0, 0, 0, 0, 0, 19],
            b"pad",
        ]
        .concat();
        let jp2h: [Vec<u8>; 9] = [
            [&ihdr[..], &free, &colr, &child(b"bpcc", &[7]), &free].concat(),
            [&free[..], &colr, &free].concat(),
            [&ihdr[..], &pclr, &free, &cmap, &cdef, &free].concat(),
            [&free[..], &ihdr, &cmap, &pclr, &pclr].concat(),
            [&ihdr[..], &cdef, &free, &cdef, &free].concat(),
            [&ihdr[..], &child(b"bpcc", &[7, 7, 7]), &free].concat(),
            [&ihdr[..], &free, &[0, 0, 0, 3], b"free", &free].concat(),
            [&ihdr[..], &xl, &free, &[0, 0, 0, 0], b"free", &free].concat(),
            [&ihdr[..], &free, &[0, 0, 0, 200], b"free", &[0; 40]].concat(),
        ];
        let mut big_pclr = vec![0, 200, 3, 7, 0x8F, 3];
        big_pclr.extend((0..200 * 4).map(|i| i as u8));
        let mut shapes: Vec<([u8; 4], Vec<u8>)> = jp2h
            .into_iter()
            .map(|payload| (*b"jp2h", payload))
            .collect();
        shapes.extend([
            (*b"pclr", [big_pclr, vec![9; 30]].concat()),
            (*b"cmap", vec![0, 0, 1, 0, 9, 9]),
            (*b"cdef", vec![0, 2, 0, 0, 0, 0, 0, 1, 0, 1, 0, 0, 0, 2, 7]),
            (*b"colr", vec![2, 0, 0, 1, 1, 1, 1]),
            (*b"colr", vec![1, 0, 0, 0, 0, 0, 17, 0]),
            (*b"bpcc", vec![7, 7, 7, 7]),
            (*b"jP  ", vec![0; 6]),
            (*b"ftyp", b"jp2 \0\0\0\0jp2 ".to_vec()),
            (*b"free", vec![0; 6]),
        ]);
        let faulty = || Err(fault("a fault before the box"));
        let slots: Vec<[Result<State>; 2]> = vec![
            [Ok(empty.clone()), Ok(full.clone())],
            [Ok(full.clone()), Ok(unmapped.clone())],
            [Ok(unmapped.clone()), Ok(empty.clone())],
            [faulty(), Ok(unmapped.clone())],
            [Ok(empty.clone()), faulty()],
        ];
        let mut answers = [0usize; 2];
        for (kind, payload) in &shapes {
            for start in &slots {
                let folded = Folded(start.clone());
                for piece in [1, 3, 7] {
                    let mut kept = None;
                    let mut len = 0;
                    loop {
                        let item = Jp2Box {
                            kind: *kind,
                            payload: &payload[..len],
                        };
                        let fresh = read_last(&folded, &item, 5, &mut None);
                        let resumed = read_last(&folded, &item, 5, &mut kept);
                        assert_eq!(
                            format!("{resumed:?}"),
                            format!("{fresh:?}"),
                            "{kind:?} of {payload:?}, cut at {len}, from {start:?}, pieces \
                             of {piece}"
                        );
                        for read in &fresh {
                            answers[usize::from(read.is_ok())] += 1;
                        }
                        if len == payload.len() {
                            break;
                        }
                        len = (len + piece).min(payload.len());
                    }
                }
            }
        }
        assert!(
            answers.iter().all(|&n| n > 1000),
            "faults, passes: {answers:?}"
        );
    }

    /// What [`read_last`] keeps of a last box of length 0 is for that box
    /// alone: a box at another offset, of another type, or shorter than the
    /// one it was kept on is read from its start, and gives what a read
    /// with nothing kept gives. The walk after the codestream never goes
    /// past such a box, and drops what it keeps with the rest of the walk.
    /// As the bytes fed only grow, a walk never meets these cases, so the
    /// keys are a guard.
    #[test]
    fn the_read_kept_of_a_last_box_is_for_that_box_alone() {
        let [empty, _] = states();
        let folded = Folded([Ok(empty.clone()), Ok(empty)]);
        let ihdr = [&[0, 0, 0, 22][..], b"ihdr", &[0; 14]].concat();
        let free = [&[0, 0, 0, 8][..], b"free"].concat();
        let read = |kept: &mut Option<OpenRead>, at: usize, kind: &[u8; 4], payload: &[u8]| {
            let item = Jp2Box {
                kind: *kind,
                payload,
            };
            let fresh = format!("{:?}", read_last(&folded, &item, at, &mut None));
            let kept = format!("{:?}", read_last(&folded, &item, at, kept));
            assert_eq!(kept, fresh, "{kind:?} at {at}, {payload:?}");
        };
        // A `jp2h` read past its `ihdr`, then one with none, at another
        // offset.
        let mut kept = None;
        read(&mut kept, 5, b"jp2h", &ihdr);
        read(&mut kept, 9, b"jp2h", &free.repeat(4));
        // A `colr` that passed, then a `pclr` at fault there, then a
        // `colr` too short.
        let mut kept = None;
        read(&mut kept, 5, b"colr", &[1, 0, 0, 0, 0, 0, 17]);
        read(&mut kept, 5, b"pclr", &[0xFF; 24]);
        let mut kept = None;
        read(&mut kept, 5, b"colr", &[1, 0, 0, 0, 0, 0, 17]);
        read(&mut kept, 5, b"colr", &[1, 0]);
    }

    /// [`fold`] refuses a record of a box past the walk's input as an
    /// internal inconsistency, not by leaving the box out of the check.
    #[test]
    fn fold_refuses_a_record_past_its_input() {
        let ihdr = [
            0, 0, 0, 22, b'i', b'h', b'd', b'r', 0, 0, 0, 4, 0, 0, 0, 4, 0, 1, 7, 7, 0, 0,
        ];
        let header = Jp2Header::parse(&ihdr).expect("an ihdr alone reads");
        let rest = [0u8; 16];
        let mut walk = AfterWalk::default();
        walk.unchecked.push((*b"colr", 8, 16));
        assert!(fold(&header, &rest, None, &mut walk).is_ok());
        walk.unchecked.push((*b"colr", 8, 17));
        assert!(matches!(
            fold(&header, &rest, None, &mut walk),
            Err(Error::Inconsistent(_))
        ));
    }
}
