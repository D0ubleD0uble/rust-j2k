//! Stage 0 — the JP2 file format (ISO/IEC 15444-1 Annex I).
//!
//! A JP2 file is a sequence of boxes around one codestream, and so is a JPH
//! file (ISO/IEC 15444-15 Annex D), which holds an HTJ2K codestream:
//!
//! ```text
//! jP   signature (12 bytes, first)
//! ftyp file type (second): `jp2 ` or `jph ` as brand or in the compatibility list
//! jp2h header superbox: ihdr, colr, bpcc, pclr, cmap, cdef, res
//! jp2c the codestream (the first one; later ones are ignored, I.5.4)
//! ```
//!
//! Other boxes are skipped without being descended into: the JPX boxes
//! (`jpch`, `jplh`, `ftbl`) and anything unknown. Only `jp2h`, `res `,
//! `uinf` and `asoc` are entered. The top-level `xml `, `uuid` and `jp2i`
//! boxes are passed through verbatim, the well-formed top-level `uinf` boxes
//! are read (see [`uuid_info`]), and so are the `xml ` boxes inside the
//! top-level `asoc` boxes, with their labels, within fixed bounds (see
//! [`asoc`]), including those after the codestream, as is the first
//! top-level `rreq` (see [`rreq`]).
//!
//! [`parse`] walks the boxes up to the first `jp2c` and hands back the
//! codestream slice with the header boxes. The rest runs before any tile data
//! is read, so `read_header` shares it with `decode`: the codestream's main
//! header is parsed, [`check_against_siz`] holds `ihdr` to its SIZ,
//! [`ChannelPlans::plan`] plans the output channels (the palette, see
//! [`palette`], then the channel definitions, see [`channels`]), and
//! [`metadata()`] builds the [`Jp2Metadata`] that rides on the
//! [`Image`](crate::Image). When the caller asks for sRGB output,
//! [`plan_srgb`] plans that conversion too (see [`srgb`]). Only then are the
//! tiles decoded and the plans applied to their samples.
//!
//! For these ways a file can bend Annex I, the walk does what OpenJPEG 2.5.0
//! does: `ihdr` may sit anywhere in `jp2h`, a second `jp2h` before the
//! codestream is merged into the first, a header box misplaced at the top
//! level after `jp2h` is applied as if it were inside, and a `jp2c` that runs
//! past the end of the file is clamped to it. The walk stops at the first
//! `jp2c`. OpenJPEG does not use that box's length: the codestream ends where
//! its tile-parts end ([`after::codestream_end_from`]), and the boxes from there on
//! are walked and read as OpenJPEG reads them once it has decoded the
//! codestream ([`boxes::walk_after_codestream_kept`], [`after::check`]). When the
//! last tile-part has `Psot = 0`, its length does not say where it ends, and
//! the box's end is used when that tile's packets end exactly there
//! ([`locate_codestream`]). The two
//! decoders still differ on some files, in both directions;
//! `docs/openjpeg-departures.md` and the reject matrix in `docs/roadmap-phase3.md`
//! list where.
//!
//! Every length is checked before use and nothing is allocated from one (see
//! [`boxes`]). Box-layer faults are [`Error::FileFormat`], and a file that
//! ends before its codestream's main header is whole is [`Error::Incomplete`]
//! (see [`parse`]); a file this decoder does not read (no `jp2 ` or `jph `
//! compatibility, or a palette mapping or column depth it does not decode) is
//! [`Error::Unsupported`].

mod after;
mod asoc;
mod boxes;
mod channels;
mod color;
mod header;
mod layout;
mod lcms;
mod list;
mod math;
mod math_data;
mod metadata;
mod palette;
mod payloads;
mod resolution;
mod rreq;
mod srgb;
mod uuid_info;

#[cfg(test)]
mod color_tests;
#[cfg(test)]
mod math_tests;
#[cfg(test)]
mod srgb_tests;
#[cfg(test)]
pub(crate) mod tests;

pub(crate) use after::check as check_after_codestream;
use list::Extender;
pub use list::{MetadataList, MetadataListIntoIter, MetadataListIter};
pub use metadata::{
    AsocXml, Association, ChannelDefinition, ChannelDefinitionEntry, ChannelType, ColorSpace,
    ColorSpecification, FileType, ImageHeader, IprBox, Jp2Metadata, LabeledXml, Payload, Ratio,
    ReaderRequirements, Res, Resolution, StandardFeature, UuidBox, UuidInfo, VendorFeature, XmlBox,
};
pub use palette::{ChannelMapping, MappingKind, Palette, PaletteColumn};
pub(crate) use payloads::{Copier, Lists};

use crate::codestream::markers::Siz;
use crate::{Component, ComponentInfo, Error, Result, WorkLimit};
use after::End;
pub(crate) use after::EndWalk;
use boxes::{AfterWalk, BoxList, Boxes, Jp2Box, type_name, walk_after_codestream_kept};
use channels::ChannelPlan;
pub(crate) use header::is_jph;
use header::{FileTypeBox, Jp2Header, Record, check_file_type};
pub(crate) use layout::BoxLayout;
use palette::PalettePlan;
pub(crate) use srgb::{IccMemo, SrgbPlan};

/// The JP2 signature box (I.5.1): length 12, type `jP  `, contents
/// `0D 0A 87 0A`.
pub(crate) const SIGNATURE: [u8; 12] = [
    0x00, 0x00, 0x00, 0x0C, b'j', b'P', b' ', b' ', 0x0D, 0x0A, 0x87, 0x0A,
];

/// Whether `bytes` open with a box of the signature box's type. Such input is
/// read as a JP2 file, so a damaged signature box is reported as one
/// ([`Error::FileFormat`]) rather than as a codestream missing its `SOC`.
/// Input of 1 to 7 bytes that starts the signature box is read as a JP2 file
/// too, so it is [`Error::Incomplete`].
pub(crate) fn looks_like_jp2(bytes: &[u8]) -> bool {
    match bytes.get(4..8) {
        Some(kind) => kind == &SIGNATURE[4..8],
        None => !bytes.is_empty() && SIGNATURE.starts_with(bytes),
    }
}

/// A JP2 file's boxes up to and including its first `jp2c`.
#[derive(Debug, Clone)]
pub(crate) struct Jp2File<'a> {
    /// The `ftyp` box's fields, its compatibility list left in the input.
    pub(crate) file_type: FileTypeBox<'a>,
    /// The `jp2h` contents, merged over every `jp2h` box and every header box
    /// misplaced at the top level after the first `jp2h`.
    pub(crate) header: Jp2Header<'a>,
    /// The color space the header declares (see [`color::read`]).
    pub(crate) color: color::Declared<'a>,
    /// The codestream: from the start of the first `jp2c` box's contents to
    /// the end of its last tile-part, or the box's contents when that end
    /// cannot be found from the tile-part lengths (see
    /// [`after::codestream_end_from`] and [`locate_codestream`]).
    pub(crate) codestream: &'a [u8],
    /// The other top-level boxes before the codestream that [`passthrough`]
    /// reads, in file order: the `xml `, `uuid`, `jp2i` and `uinf` boxes and
    /// the first `rreq` ([`Reported`]). The rest (header boxes misplaced
    /// before `jp2h`, which OpenJPEG ignores, the JPX boxes and unknown ones)
    /// are skipped without a record, so padding of such boxes holds no
    /// memory. Empty where the read took what an earlier walk read of these
    /// boxes ([`Walks::walked_for`]), and the walks hold their lists.
    pub(crate) other: Vec<Jp2Box<'a>>,
    /// How many of these boxes the file holds before the codestream: as many
    /// as `other` holds, unless the read took an earlier walk's result.
    pub(crate) other_count: usize,
    /// The boxes after the codestream, from just after its last
    /// tile-part, as far as OpenJPEG's walk there follows them (see
    /// [`boxes::walk_after_codestream_kept`]): those the metadata copies, where
    /// `after_box` is `None`, and the last box walked when it has length
    /// 0. When [`Jp2File::after_read`] is set, [`after::check`] reads that
    /// last box, after the whole ones [`Jp2File::after_checked`] holds the
    /// reading of.
    pub(crate) after_codestream: BoxList<'a>,
    /// What [`after::check`] gives on the whole boxes after the codestream
    /// that it reads ([`after::fold`]), which are read once and not held.
    pub(crate) after_checked: after::Checked,
    /// The whole boxes after both the codestream and the `jp2c` box, walked
    /// the same way. Their `xml `, `uuid`, `jp2i` and `uinf` boxes are
    /// reported, like those in `other`. This differs from `after_codestream`
    /// when the box is longer than its codestream: padding inside the box is
    /// skipped by its length here. `None` when the two walks start at the
    /// same byte, so the boxes are held once, in `after_codestream`; read
    /// them through [`Jp2File::after_box`].
    pub(crate) after_box: Option<BoxList<'a>>,
    /// Whether OpenJPEG reads the boxes after the codestream: true when the
    /// codestream's end was found from its tile-part lengths. When the last
    /// tile-part has `Psot = 0`, OpenJPEG runs it to the end of the file and
    /// its walk there finds nothing, even when the codestream ends at the
    /// `jp2c` box's end; when the end cannot be found, the codestream does
    /// not decode.
    pub(crate) after_read: bool,
    /// The length fault that ended the walk after the codestream, reported by
    /// [`after::check`] after the boxes before it.
    pub(crate) after_fault: Option<Error>,
    /// Whether the input ends inside the last box the walk after the
    /// codestream reached, the fault's or the last whole one's (see
    /// [`boxes::AfterCodestream::open`]).
    pub(crate) after_open: bool,
    /// What the boxes after the codestream can still do as bytes are
    /// appended ([`AfterBoxes`]).
    pub(crate) after: AfterBoxes,
    /// Whether the codestream a longer input decodes is this one
    /// ([`CodestreamEnd`]).
    pub(crate) codestream_end: CodestreamEnd,
    /// Where the walk that finds where the codestream ends stopped
    /// ([`after::codestream_end_from`]), when the input cuts it short and
    /// the `jp2c` box ends where its header says, within the input. Until a
    /// longer input lets that walk reach an end or a fault, the codestream
    /// of that input is this one, the box's payload, and nothing after it
    /// is read.
    pub(crate) end_walk: Option<after::EndWalk>,
}

/// What the boxes after the codestream can still do as bytes are appended
/// to the input, for the hold of a stream that may still grow
/// ([`Hold`](crate::pipeline::hold::Hold)).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AfterBoxes {
    /// A box there can still be read and turn at fault, which the decode
    /// meets before the tile-parts: the end of the codestream is not found
    /// yet, or the walk after it can still read a box whose type
    /// [`after::check`] reads.
    Open,
    /// A box there can still be read, but what [`after::check`] gives now
    /// it gives whatever bytes follow, where it passes now: OpenJPEG reads
    /// the boxes after the codestream, and its walk there ends on a `colr`
    /// of length 0 ([`after::passes_on`]). The codestream ends at its
    /// `EOC`, so it is the same whatever follows.
    Passing,
    /// No byte appended changes what [`after::check`] gives: OpenJPEG never
    /// reads the boxes after the codestream, as it steps to a last
    /// tile-part with `Psot = 0` or the tile-part chain is broken on bytes
    /// in, or its walk there stopped for good
    /// ([`boxes::AfterCodestream::ended`]) or ends on a box of length 0 of a
    /// type `check` does not read, such as `xml ` ([`after::settled`]).
    /// Then the [`codestream`](Jp2File::codestream) of a longer input
    /// starts with this one, as a raw codestream's does: it is fixed, or it
    /// runs to the end of the input.
    Final,
}

/// Whether the codestream a longer input decodes is this one, for the hold
/// of a stream that may still grow
/// ([`Hold`](crate::pipeline::hold::Hold)).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CodestreamEnd {
    /// More bytes can add tile-parts to it until they close at an `EOC`, or
    /// its last tile-part has `Psot = 0` and runs to the end of the input.
    /// One that ends at an `EOC` is the same whatever follows, and the walk
    /// of its tile-parts closes.
    Grows,
    /// The decode reads the same codestream, and nothing after it, whatever
    /// bytes follow, though its tile-parts never close: the tile-part chain
    /// is broken on bytes in ([`after::End::Broken`]), so the codestream is
    /// the `jp2c` box's payload, and the box ends where its header says,
    /// within the input ([`boxes::Boxes::last_was_whole`]).
    Fixed,
}

impl<'a> Jp2File<'a> {
    /// The whole boxes after both the codestream and the `jp2c` box (see
    /// [`Jp2File::after_box`](field@Jp2File::after_box)).
    pub(crate) fn after_box(&self) -> &BoxList<'a> {
        self.after_box.as_ref().unwrap_or(&self.after_codestream)
    }
}

/// Picks the top-level boxes before the codestream that [`passthrough`]
/// reads, so that [`Jp2File::other`] holds a record for those alone.
#[derive(Default)]
struct Reported {
    /// Whether an `rreq` has been kept: only the first is read.
    rreq: bool,
}

impl Reported {
    /// Whether to keep a box of type `kind`, met in file order.
    fn keeps(&mut self, kind: [u8; 4]) -> bool {
        match &kind {
            b"xml " | b"uuid" | b"jp2i" | b"uinf" | b"asoc" => true,
            b"rreq" => !core::mem::replace(&mut self.rreq, true),
            _ => false,
        }
    }
}

/// A fault of the boxes, and whether more bytes can change it.
#[derive(Debug)]
pub(crate) struct BoxFault {
    pub(crate) error: Error,
    /// Whether the input ends inside the box at fault, so that more bytes
    /// can complete it or change what it holds, and with it the error: a
    /// box that runs past the end of the input, or one of length 0, which
    /// runs to the end. Only a stream that may still grow can take such a
    /// fault as other than final.
    pub(crate) open: bool,
}

impl From<Error> for BoxFault {
    /// A fault no later byte changes.
    fn from(error: Error) -> Self {
        BoxFault { error, open: false }
    }
}

impl From<BoxFault> for Error {
    fn from(fault: BoxFault) -> Self {
        fault.error
    }
}

/// Walk a JP2 file's top-level boxes to the first `jp2c`. `packet_work` is
/// the caller's tier-2 work limit, which also bounds the walk of a
/// `Psot = 0` tile that finds where the codestream ends
/// ([`packets_end_at`]).
///
/// Input that ends before the `jp2c` box's header is whole is
/// [`Error::Incomplete`]: inside the signature box, after it, between boxes
/// or inside one. Every box the input holds in full is read first, and a box
/// cut short whose type is already wrong (not `ftyp` second, or `jp2c` with
/// no `jp2h` before it) is the whole file's [`Error::FileFormat`].
pub(crate) fn parse<'a>(bytes: &'a [u8], packet_work: &WorkLimit) -> Result<Jp2File<'a>> {
    Ok(parse_boxes(bytes, packet_work)?)
}

/// [`parse`], with whether more bytes can change its error. A box of length
/// 0 before the codestream runs to the end of the input, so the file has no
/// `jp2c` and fails whatever follows. Where that box is the `ftyp` or a
/// `jp2h`, whose contents are read, the error is open: more bytes in the box
/// can bring a fault in it, or take one away and leave "no `jp2c`". The
/// exception is a fault of a whole child of such a `jp2h`, as an `ihdr` of
/// the wrong length, which the children after it cannot change. Every fault
/// of an `ftyp` of length 0 stays open: more bytes add compatibility codes,
/// one of which may be `jp2 `, and a byte or three leaves the box out of
/// whole codes. Every other error here is of whole boxes, or of a cut box's
/// type, which more bytes cannot make right. That one is open only where
/// the box after the signature is cut inside an `XLBox` that can still be
/// below 16, a fault a read of the whole box meets first; that of a `jp2c`
/// cannot be.
pub(crate) fn parse_boxes<'a>(
    bytes: &'a [u8],
    packet_work: &WorkLimit,
) -> std::result::Result<Jp2File<'a>, BoxFault> {
    parse_boxes_in(bytes, packet_work, &mut Walks::default(), false)
}

/// [`parse_boxes`], going on from where `walks` holds that the walks past
/// the boxes before the codestream stopped on a shorter input that `bytes`
/// extend, and keeping in it where they stop now ([`Walks`]). It gives
/// what `parse_boxes` gives. The records `walks` holds of the boxes after
/// the codestream go out with the file it gives, which lists those boxes
/// from them, and [`Walks::give_back`] takes them back; until it does, the
/// next parse walks those boxes from the start.
pub(crate) fn parse_boxes_kept<'a>(
    bytes: &'a [u8],
    packet_work: &WorkLimit,
    walks: &mut Walks,
) -> std::result::Result<Jp2File<'a>, BoxFault> {
    parse_boxes_in(bytes, packet_work, walks, true)
}

/// [`parse_boxes_kept`], keeping the records of the header boxes in `walks`
/// only if `keep_records` is set: a parse whose walks are let go after it
/// keeps none. A parse that keeps them takes what the walk before the
/// codestream read from them, where they hold it for this input
/// ([`Walks::walked_for`]), and walks those boxes only where they do not.
fn parse_boxes_in<'a>(
    bytes: &'a [u8],
    packet_work: &WorkLimit,
    walks: &mut Walks,
    keep_records: bool,
) -> std::result::Result<Jp2File<'a>, BoxFault> {
    let walked = match keep_records.then(|| walks.walked_for(bytes)).flatten() {
        Some(walked) => walked?,
        None => walk_before(bytes, walks, keep_records)?,
    };
    let Before {
        file_type,
        header,
        color,
        other,
        other_count,
        boxes,
        item,
    } = walked;
    let whole = boxes.last_was_whole();
    let (codestream, rest, reads, end_walk) =
        locate_codestream(bytes, item.payload, boxes.rest(), packet_work, walks);
    // Both walks after the codestream run to the end of the input, so each
    // starts where its bytes do.
    let from = |rest: &[u8]| bytes.len() - rest.len();
    // Both are ends of the file; the shorter starts later.
    let past_box = boxes.rest();
    let box_longer = past_box.len() < rest.len();
    // The metadata reads the boxes after the `jp2c` box where they are
    // not those after the codestream, so only that walk holds them.
    let after = walk_after_codestream_kept(rest, from(rest), !box_longer, true, &mut walks.after);
    let after_checked = after::fold(&header, rest, after.boxes.open_last(), &mut walks.after)?;
    let settled = match reads {
        AfterRead::Yes => after::settled(&after),
        AfterRead::Never | AfterRead::Broken => true,
        AfterRead::NotYet => false,
    };
    let passes_on = reads == AfterRead::Yes && !settled && after::passes_on(&after);
    let after_box = box_longer.then(|| {
        walk_after_codestream_kept(past_box, from(past_box), true, false, &mut walks.after_box)
            .boxes
    });
    Ok(Jp2File {
        file_type,
        header,
        color,
        codestream,
        other,
        other_count,
        after_codestream: after.boxes,
        after_checked,
        after_box,
        after_read: reads == AfterRead::Yes,
        after_fault: after.fault,
        after_open: after.open,
        after: if settled {
            AfterBoxes::Final
        } else if passes_on {
            AfterBoxes::Passing
        } else {
            AfterBoxes::Open
        },
        codestream_end: if reads == AfterRead::Broken && whole {
            CodestreamEnd::Fixed
        } else {
            CodestreamEnd::Grows
        },
        end_walk: end_walk.filter(|_| whole),
    })
}

/// What the walk of the boxes before the codestream gives
/// [`parse_boxes_in`]: the `ftyp`, the header and the color space it
/// declares, the boxes the metadata reports there, and the `jp2c` box, with
/// the walk of the top-level boxes just past it.
struct Before<'a> {
    file_type: FileTypeBox<'a>,
    header: Jp2Header<'a>,
    color: color::Declared<'a>,
    other: Vec<Jp2Box<'a>>,
    other_count: usize,
    boxes: Boxes<'a>,
    item: Jp2Box<'a>,
}

/// Walk the boxes of `bytes` before the codestream and check them, for
/// [`parse_boxes_in`]. With `keep_records`, `walks` are kept for the `jp2c`
/// box found ([`Walks::fit`]), and keep the records of the header boxes and
/// what the walk read, or the fault it found once that box was found
/// ([`Walked`]).
fn walk_before<'a>(
    bytes: &'a [u8],
    walks: &mut Walks,
    keep_records: bool,
) -> std::result::Result<Before<'a>, BoxFault> {
    let (mut boxes, file_type) = read_file_type(bytes)?;
    // Where the walks hold the records of the header boxes, the header
    // boxes are walked and checked, and the records kept are taken in place
    // of new ones. A walk whose `jp2c` start the walks were not kept for
    // reads them again, recording them.
    let mut kept = Kept {
        records_kept: walks.header.is_some(),
        ..Kept::default()
    };
    let mut item = walk_to_codestream(&mut boxes, &mut kept)?;
    let start = |boxes: &Boxes<'_>, item: &Jp2Box<'_>| {
        bytes
            .len()
            .checked_sub(boxes.rest().len() + item.payload.len())
    };
    if kept.records_kept
        && !start(&boxes, &item).is_some_and(|start| walks.keeps_for(start, bytes.len()))
    {
        (boxes, _) = read_file_type(bytes)?;
        kept = Kept::default();
        item = walk_to_codestream(&mut boxes, &mut kept)?;
    }
    // Where the `jp2c` box's header starts.
    let at = boxes.last_start();
    // The walks are kept for this `jp2c` start now. The boxes before it are
    // the same in a longer input, so what the walk read of them, or the
    // fault it found in them, is kept for a later read to take.
    let jp2c_start = start(&boxes, &item).filter(|_| keep_records);
    if let Some(start) = jp2c_start {
        walks.fit(start, bytes.len());
    }
    let keep = |walks: &mut Walks, read: std::result::Result<BeforeRead, Error>| {
        if jp2c_start.is_some() {
            walks.walked = Some(Box::new(Walked::of(bytes, at, read)));
        }
    };
    let Kept {
        header,
        other,
        records_kept,
        ..
    } = kept;
    let count = other.len();
    let Some(mut header) = header else {
        keep(walks, Err(no_jp2h()));
        return Err(no_jp2h().into());
    };
    if records_kept {
        let records = walks
            .header
            .as_ref()
            .ok_or_else(|| Error::inconsistent("no header box records kept"))?;
        header.adopt(records)?;
    }
    let color = match color::check_bpcc(&header).and_then(|()| color::read(&header)) {
        Ok(color) => color,
        Err(error) => {
            keep(walks, Err(error.clone()));
            return Err(error.into());
        }
    };
    if let Some(scan) = header.color().kept(bytes) {
        let read = BeforeRead {
            file_type: file_type.kept(bytes),
            ihdr: header.ihdr,
            ihdr_at: header.ihdr_at,
            color: scan,
            other_count: count,
        };
        keep(walks, Ok(read));
    }
    // The walks keep the records for a later walk to take, if they hold none.
    // What the metadata reports of these boxes is read once the palette,
    // `cmap` and `cdef` pass ([`box_layout`]), so a file at fault there
    // keeps none of it; a later read then takes all it needs of them from
    // the walks ([`Walks::walked_for`]).
    if jp2c_start.is_some() && walks.header.is_none() {
        walks.header = Some(header.records());
    }
    Ok(Before {
        file_type,
        header,
        color,
        other,
        other_count: count,
        boxes,
        item,
    })
}

/// Read the signature box and the `ftyp` box after it, for
/// [`parse_boxes`] and [`BoxesCut::start`]. Returns the walk of the
/// top-level boxes, just past the `ftyp`.
fn read_file_type(bytes: &[u8]) -> std::result::Result<(Boxes<'_>, FileTypeBox<'_>), BoxFault> {
    if SIGNATURE.starts_with(bytes) && bytes.len() < SIGNATURE.len() {
        return Err(Error::incomplete("the input ends inside the JP2 signature box").into());
    }
    if !bytes.starts_with(&SIGNATURE) {
        return Err(Error::file_format(
            "the file must open with the 12-byte JP2 signature box (`jP  ` holding \
             0D 0A 87 0A)",
        )
        .into());
    }

    let mut boxes = Boxes::top_level(bytes, SIGNATURE.len());
    let not_ftyp = |kind: [u8; 4]| {
        Error::file_format(format!(
            "the `ftyp` box must follow the signature, not `{}`",
            type_name(kind)
        ))
    };
    // A fault of the `ftyp` box: open if it has length 0.
    let of_box = |boxes: &Boxes<'_>, error: Error| BoxFault {
        error,
        open: boxes.last_was_open_ended(),
    };
    let file_type = match boxes.next() {
        Some(Ok(ftyp)) if &ftyp.kind == b"ftyp" => {
            check_file_type(&ftyp).map_err(|error| of_box(&boxes, error))?
        }
        Some(Ok(other)) => return Err(not_ftyp(other.kind).into()),
        // A box cut short is judged on its type once that has arrived. More
        // bytes cannot make the type right, so the fault is final, unless a
        // fault of its `XLBox` can still come, which a read of the whole
        // box meets first ([`Boxes::cut_in_length`]; never for a `jp2c`).
        Some(Err(error @ Error::Incomplete(_))) => match boxes.cut_kind() {
            Some(kind) if &kind != b"ftyp" => {
                return Err(BoxFault {
                    error: not_ftyp(kind),
                    open: boxes.cut_in_length(),
                });
            }
            _ => return Err(error.into()),
        },
        Some(Err(error)) => return Err(error.into()),
        None => {
            return Err(Error::incomplete("the input ends after the JP2 signature box").into());
        }
    };
    Ok((boxes, file_type))
}

/// What [`walk_to_codestream`] keeps of the boxes before the codestream.
/// [`parse_boxes`] keeps all it reads ([`Kept`]); a [`BoxesCut`] keeps only
/// the first `ihdr`, which is all that decides how the boxes after it are
/// read.
trait BeforeCodestream<'a> {
    /// Whether a `jp2h` box has been read.
    fn has_jp2h(&self) -> bool;
    /// Read a `jp2h` box, the first or a later one merged into it, whose
    /// contents `payload` start at `at` of `input`.
    fn jp2h(
        &mut self,
        input: &'a [u8],
        at: usize,
        payload: &'a [u8],
    ) -> std::result::Result<(), BoxFault>;
    /// Take any other box before the codestream, whose contents start at
    /// `at` of the input.
    fn other(&mut self, item: Jp2Box<'a>, at: usize);
}

/// What [`parse_boxes`] keeps of the boxes before the codestream.
#[derive(Default)]
struct Kept<'a> {
    header: Option<Jp2Header<'a>>,
    other: Vec<Jp2Box<'a>>,
    /// Whether the header boxes are walked and checked but not recorded,
    /// as the walks hold the records of them ([`Walks::header`]).
    records_kept: bool,
    reported: Reported,
}

impl<'a> BeforeCodestream<'a> for Kept<'a> {
    fn has_jp2h(&self) -> bool {
        self.header.is_some()
    }

    fn jp2h(
        &mut self,
        input: &'a [u8],
        at: usize,
        payload: &'a [u8],
    ) -> std::result::Result<(), BoxFault> {
        let merged = match self.header.take() {
            // The `colr` boxes are recorded for the metadata's list of them,
            // as the other boxes it reports are: a walk runs only where the
            // walks hold no such list, or for another `jp2c` start.
            None => Jp2Header::parse(
                input,
                at,
                payload,
                Record {
                    children: !self.records_kept,
                    colr: true,
                },
            ),
            Some(first) => first.merge(at, payload),
        };
        self.header = Some(merged?);
        Ok(())
    }

    fn other(&mut self, item: Jp2Box<'a>, at: usize) {
        let taken = self
            .header
            .as_mut()
            .is_some_and(|header| header.add_misplaced(item, at));
        if !taken && self.reported.keeps(item.kind) {
            self.other.push(item);
        }
    }
}

/// What a [`BoxesCut`] keeps of the boxes before the codestream: the first
/// `ihdr`, once a `jp2h` has been read. A later `jp2h` is checked against it
/// alone ([`Jp2Header::of_ihdr`]). Any other box is skipped, which cannot
/// fail.
#[derive(Default)]
struct FirstIhdr(Option<header::Ihdr>);

impl<'a> BeforeCodestream<'a> for FirstIhdr {
    fn has_jp2h(&self) -> bool {
        self.0.is_some()
    }

    fn jp2h(
        &mut self,
        input: &'a [u8],
        at: usize,
        payload: &'a [u8],
    ) -> std::result::Result<(), BoxFault> {
        // Only the `ihdr` is kept, so nothing is recorded.
        let read = match self.0 {
            None => Jp2Header::parse(input, at, payload, Record::NONE),
            Some(ihdr) => Jp2Header::of_ihdr(ihdr).merge(at, payload),
        };
        self.0 = Some(read?.ihdr);
        Ok(())
    }

    fn other(&mut self, _: Jp2Box<'a>, _: usize) {}
}

/// Walk the top-level boxes after the `ftyp` to the first `jp2c`, which it
/// returns, whole or running to the end of the input; its header starts at
/// [`Boxes::last_start`]. With
/// [`read_file_type`] before it, it holds every rule [`parse_boxes`] applies
/// before a `jp2c` is found, so that a [`BoxesCut`] applies the same ones:
/// what fails, what is [`Error::Incomplete`], and which faults are open. The
/// ones left to `parse_boxes` run only once a `jp2c` is found, where a
/// `BoxesCut` stops: the refusal of a `jp2c` with no `jp2h`, and the `bpcc`
/// and color checks.
fn walk_to_codestream<'a>(
    boxes: &mut Boxes<'a>,
    kept: &mut impl BeforeCodestream<'a>,
) -> std::result::Result<Jp2Box<'a>, BoxFault> {
    // Whether a box with length 0 ("to the end of the file") was read, for the
    // message when it swallowed the boxes meant to follow it, and whether it
    // was the `ftyp` or a `jp2h`, whose contents more bytes can still fault.
    let mut open_ended = boxes.last_was_open_ended();
    let mut open_read = open_ended;
    while let Some(item) = boxes.next() {
        let item = match item {
            // A `jp2c` cut inside its 16-byte header still needs a `jp2h`
            // before it.
            Err(Error::Incomplete(_)) if !kept.has_jp2h() && boxes.cut_kind() == Some(*b"jp2c") => {
                return Err(no_jp2h().into());
            }
            item => item?,
        };
        open_ended = boxes.last_was_open_ended();
        open_read = open_ended && &item.kind == b"jp2h";
        let at = boxes.payload_start(&item);
        match &item.kind {
            b"jp2h" => kept
                .jp2h(boxes.data(), at, item.payload)
                .map_err(|fault| BoxFault {
                    open: fault.open && boxes.last_was_open_ended(),
                    ..fault
                })?,
            b"jp2c" => return Ok(item),
            _ => kept.other(item, at),
        }
    }
    // Every box read was whole, so the input ends between boxes: more may
    // follow, unless a box of length 0 claimed the rest of the file.
    if !open_ended {
        return Err(Error::incomplete("the input ends before the `jp2c` codestream box").into());
    }
    let missing = if kept.has_jp2h() {
        "the file has no `jp2c` codestream box"
    } else {
        "the file has no `jp2h` header box and no `jp2c` codestream box"
    };
    Err(BoxFault {
        error: Error::file_format(format!(
            "{missing}: a box of length 0 (to the end of the file) swallowed the rest"
        )),
        open: open_read,
    })
}

/// A `jp2c` codestream box with no `jp2h` before it.
fn no_jp2h() -> Error {
    Error::file_format("the file has no `jp2h` header box before its `jp2c` codestream box")
}

/// Where [`parse_boxes`] stopped when the input ended before the `jp2c` box,
/// so that a walk of more of the same input goes on from there instead of
/// from the signature: where the next box starts, after the boxes read
/// whole, and the first `ihdr`, once a `jp2h` is read. Only the input
/// ending there is kept: a walk that meets anything else stops, and
/// `parse_boxes` reads the file from the start.
///
/// Both walks are the same code ([`read_file_type`] and
/// [`walk_to_codestream`]), so they apply the same rules.
pub(crate) struct BoxesCut {
    /// Where the next box starts.
    pos: usize,
    /// The first `ihdr`, once a `jp2h` has been read.
    ihdr: FirstIhdr,
}

impl BoxesCut {
    /// Where `parse_boxes` stops on `bytes`, if it gives
    /// [`Error::Incomplete`] there, of no box of length 0: the input ends
    /// before the `jp2c` box, and every box before it is whole and passes.
    pub(crate) fn start(bytes: &[u8]) -> Option<Self> {
        let (boxes, _) = read_file_type(bytes).ok()?;
        let mut cut = BoxesCut {
            pos: 0,
            ihdr: FirstIhdr::default(),
        };
        cut.walk(boxes).is_some().then_some(cut)
    }

    /// Go on with the walk over `bytes`, which extend those it had. If
    /// `parse_boxes` still gives [`Error::Incomplete`] before the `jp2c`
    /// box, that error, with the walk kept at where it now stops. `None`
    /// where it may give anything else: a `jp2c` box, a box of length 0 or
    /// a fault. The walk is then stale.
    ///
    /// It reads each whole box once: the boxes before `pos` bear on those
    /// after only through the first `ihdr`.
    pub(crate) fn resume(&mut self, bytes: &[u8]) -> Option<Error> {
        self.walk(Boxes::top_level(bytes, self.pos))
    }

    /// Walk `boxes` on to the codestream, from where the walk stopped.
    fn walk(&mut self, mut boxes: Boxes<'_>) -> Option<Error> {
        match walk_to_codestream(&mut boxes, &mut self.ihdr) {
            Err(BoxFault {
                error: error @ Error::Incomplete(_),
                open: false,
            }) => {
                self.pos = boxes.pos();
                Some(error)
            }
            _ => None,
        }
    }
}

/// Find the codestream that starts with the `jp2c` box's contents `payload`,
/// the box being followed by `rest` in `file`. Returns the codestream, the
/// bytes after it, whether OpenJPEG reads those bytes as boxes, and, where
/// the input cuts short the walk that finds where the codestream ends
/// ([`after::codestream_end_from`]), where that walk stopped.
///
/// OpenJPEG reads the codestream from the start of the box to wherever its
/// tile-parts end, whatever the box's length says. When every tile-part has a
/// length, that is just after `EOC`, and the boxes from there on are walked.
/// A last tile-part of `Psot = 0` runs to the end of the file and nothing
/// after it is walked. Its length does not say where the codestream ends, so
/// the box's end is used when the box shows it is the end:
///
/// - The box's contents end in `EOC`: they are the codestream.
/// - The box ends at least two bytes before the end of the file, it holds
///   every tile-part's `SOT`, and the packets of the `Psot = 0` tile-part's
///   tile end exactly at the box's end ([`packets_end_at`]). The boxes after
///   the box are walked for their metadata.
///
/// Otherwise the codestream runs to the end of the file, and any bytes after
/// its last packet are refused as for a raw codestream. When the tile-part
/// chain is broken, the box's contents go to the codestream parser to be
/// rejected (or to `read_header`, which reads only the main header).
///
/// The walks go on from where `walks` holds they stopped ([`Walks`]).
fn locate_codestream<'a>(
    file: &'a [u8],
    payload: &'a [u8],
    rest: &'a [u8],
    packet_work: &WorkLimit,
    walks: &mut Walks,
) -> (&'a [u8], &'a [u8], AfterRead, Option<EndWalk>) {
    // `payload` and `rest` are the end of `file`, back to back.
    let start = file.len().checked_sub(rest.len() + payload.len());
    let Some((start, tail)) = start.and_then(|start| Some((start, file.get(start..)?))) else {
        return (payload, rest, AfterRead::NotYet, None);
    };
    walks.fit(start, file.len());
    let (codestream, rest, reads): (_, &[u8], _) =
        match after::codestream_end_from(tail, &mut walks.end) {
            End::At(end) => (&tail[..end], &tail[end..], AfterRead::Yes),
            End::OpenLastPart(_) if payload.ends_with(&[0xFF, 0xD9]) => {
                (payload, rest, AfterRead::Never)
            }
            // The codestream parser gives a `Psot = 0` tile-part all but the
            // last two bytes of its slice, the room for an `EOC`, so a slice
            // two bytes past the box ends the tile-part at the box's end.
            // `rest` under two bytes leaves no room for it.
            End::OpenLastPart(tile) if walks.payload_ends_open(payload) => {
                match tail.get(..payload.len() + 2) {
                    Some(cut) if walks.packets_end_at(cut, tile, packet_work) => {
                        (cut, rest, AfterRead::Never)
                    }
                    _ => (tail, &[], AfterRead::Never),
                }
            }
            End::OpenLastPart(_) => (tail, &[], AfterRead::Never),
            End::Broken => (payload, rest, AfterRead::Broken),
            End::Unknown => return (payload, rest, AfterRead::NotYet, Some(walks.end)),
        };
    (codestream, rest, reads, None)
}

/// What a header read of a stream that may still grow keeps of the walks
/// [`parse_boxes`] takes past the boxes before the codestream, so that the
/// next read of more of the same input goes on from where they stopped
/// ([`parse_boxes_kept`]) instead of from the `jp2c` box: the walk that
/// finds where the codestream ends ([`after::codestream_end_from`]), the
/// same walk over the `jp2c` box's contents alone, what [`packets_end_at`]
/// gave, and the two walks of the boxes after the codestream
/// ([`boxes::walk_after_codestream_kept`]). So the reads after each feed
/// step over the tile-parts and those boxes about once in all, but for the
/// last step of each walk, which each read takes again.
///
/// Each walk reads only bytes before the end of the input it was taken on,
/// and goes on in a longer input that starts with the same bytes through
/// the same steps to the same place, so a read that goes on gives what a
/// read from the start gives. That rests on the bytes fed only growing:
/// what is kept is for a `jp2c` box whose contents start at one offset of
/// the input, and is dropped for another, or for an input shorter than the
/// one it was kept on. Only what the walk of the boxes before the codestream
/// read ([`Walks::walked`]) checks the bytes before: a hash of a sample of
/// them, a tripwire, not a proof. Nothing checks the bytes the other walks
/// read.
///
/// It also keeps what the walk before the codestream read of the boxes
/// there, the records of their header boxes, and the metadata's lists of
/// them ([`Walks::walked`], [`Walks::header`], [`Walks::before`]), so a
/// later read walks none of those boxes.
#[derive(Debug, Default)]
pub(crate) struct Walks {
    /// Where the `jp2c` box's contents start in the input.
    start: usize,
    /// The bytes of the input when it was last kept.
    len: usize,
    /// The walk that finds where the codestream ends, over the bytes from
    /// `start` to the end of the input.
    end: EndWalk,
    /// The same walk over the `jp2c` box's contents, and their length
    /// then. The contents of the box in a longer input extend those in a
    /// shorter one: they are whole and the same, or they run to the end
    /// of the input.
    payload: Option<(usize, EndWalk)>,
    /// What [`packets_end_at`] gave, for the slice from `start` of this
    /// length, under this work limit.
    probe: Option<(usize, WorkLimit, bool)>,
    /// The walk after the codestream ([`Jp2File::after_codestream`]).
    after: AfterWalk,
    /// The walk after the `jp2c` box ([`Jp2File::after_box`]).
    after_box: AfterWalk,
    /// What the metadata read of the boxes before the codestream: the lists
    /// of [`Lists`] as they stand before any box after it, with the `ftyp`,
    /// the `colr` list and the box layout. Those boxes are the same for as
    /// long as the walks are kept, for one `jp2c` start, so a walk after
    /// the codestream that starts again (its start moves with each feed
    /// while the codestream's end is not found) starts from a clone of
    /// these and reads only the boxes after the codestream. They are built
    /// once the palette, `cmap` and `cdef` pass ([`box_layout`]), and a read
    /// that ends in a final error before the metadata, other than a refusal
    /// of the options or a limit, lets go of them
    /// ([`Walks::release_lists`]): every later read gives that error again
    /// before it needs them.
    before: Option<Lists>,
    /// The records of the header boxes the walk before the codestream
    /// made: those in each `jp2h` and those misplaced after the first. The
    /// boxes are the same for as long as the walks are kept, so a later read
    /// takes these with what the walk read ([`Walks::walked`]), and a walk
    /// of those boxes checks them and takes these in place of new records
    /// ([`Jp2Header::adopt`]).
    header: Option<header::Records>,
    /// What the walk before the codestream read of the boxes there, or the
    /// fault it found in them once it found the `jp2c` box. The boxes are
    /// the same for as long as the walks are kept, so a later read takes
    /// this in place of walking them ([`Walks::walked_for`]). Boxed, as
    /// most decoders read no JP2 file.
    walked: Option<Box<Walked>>,
    /// The transforms the sRGB plans built from the file's ICC profile,
    /// which each read plans again ([`IccMemo`]).
    icc: IccMemo,
}

/// [`Walks::walked`]: what the walk of the boxes before the codestream
/// read, apart from the input, and where it found the `jp2c` box.
#[derive(Debug)]
struct Walked {
    /// Where the `jp2c` box's header starts in the input.
    at: usize,
    /// A hash of a sample of the input before the `jp2c` box
    /// ([`sample_hash`](crate::pipeline::header::sample_hash)).
    sample: u64,
    /// What the walk read, or the fault it found: that of a `jp2c` with no
    /// `jp2h` before it, of a `bpcc` or of a `colr`.
    read: Result<BeforeRead>,
    /// The fault [`box_layout`] found in the palette, `cmap` and `cdef`,
    /// which are among those boxes, so a later read gives it again without
    /// reading them.
    layout_fault: Option<Error>,
}

impl Walked {
    /// What the walk read of `bytes`, or the fault it found, with the
    /// `jp2c` box's header at `at`.
    fn of(bytes: &[u8], at: usize, read: Result<BeforeRead>) -> Self {
        Walked {
            at,
            sample: crate::pipeline::header::sample_hash(bytes.get(..at).unwrap_or_default()),
            read,
            layout_fault: None,
        }
    }
}

/// What a walk of the boxes before the codestream read of them that passed,
/// apart from the input: the `ftyp`, the first `ihdr` and where it sat among
/// the header boxes, what was read of the `colr` boxes, and how many boxes
/// the metadata reports there. The records of the header boxes are kept
/// apart ([`Walks::header`]).
#[derive(Debug)]
struct BeforeRead {
    file_type: header::KeptFileType,
    ihdr: header::Ihdr,
    ihdr_at: usize,
    color: color::KeptScan,
    other_count: usize,
}

/// The lists a read of a JP2 file shares and adds to: those of the walk
/// after the codestream it reads ([`Walks::reported`]), and what the
/// metadata read of the boxes before the codestream, which those lists
/// start from.
pub(crate) struct KeptLists<'k> {
    pub(crate) lists: &'k mut Lists,
    pub(crate) before: &'k mut Option<Lists>,
    /// The transforms the sRGB plans built, kept with the walks too.
    pub(crate) icc: &'k mut IccMemo,
    /// The fault [`box_layout`] found, kept with what the walk before the
    /// codestream read ([`Walked::layout_fault`]), where the walks hold it.
    pub(crate) layout_fault: Option<&'k mut Option<Error>>,
}

impl Walks {
    /// What the metadata kept of the boxes it reported from the walk after
    /// the codestream that `file` reads them from ([`Jp2File::after_box`]).
    /// Lists that the walk started again with hold nothing yet, so they
    /// start from what was read of the boxes before the codestream, shared.
    pub(crate) fn reported(&mut self, file: &Jp2File<'_>) -> KeptLists<'_> {
        let lists = if file.after_box.is_some() {
            &mut self.after_box.reported
        } else {
            &mut self.after.reported
        };
        if lists.other.is_none() {
            if let Some(before) = &self.before {
                *lists = before.clone();
            }
        }
        KeptLists {
            lists,
            before: &mut self.before,
            icc: &mut self.icc,
            layout_fault: self.walked.as_mut().map(|walked| &mut walked.layout_fault),
        }
    }

    /// Take back the boxes the walks after the codestream lent to `file`,
    /// their parse, so that the next parse goes on from them
    /// ([`AfterWalk::give_back`]).
    pub(crate) fn give_back(&mut self, file: Jp2File<'_>) {
        self.after.give_back(file.after_codestream);
        if let Some(boxes) = file.after_box {
            self.after_box.give_back(boxes);
        }
    }

    /// What the walk of the boxes of `bytes` before the codestream gives,
    /// from what an earlier walk read ([`Walks::walked`]), without walking
    /// them: the same file type, header, color space and count of boxes the
    /// metadata reports, or the same fault. `None` where the walks do not
    /// hold it for `bytes`, which the caller then walks:
    ///
    /// - the key: `bytes` are no shorter than the input the walks were kept
    ///   on, hold a `jp2c` box header where the walk found it, whose
    ///   contents start where the walks were kept for, and hash the same
    ///   sample before it. The bytes fed only grow, so a no shorter input
    ///   holds the same boxes before the `jp2c` box, and a walk of them gives
    ///   what it gave. The sample is a cheap defense against a read of
    ///   another input on the same walks, not a proof.
    /// - the records of the header boxes ([`Walks::header`]), kept with it.
    ///
    /// It is taken whether or not the walks hold the metadata's lists of
    /// those boxes ([`Walks::before`]). The read that kept it builds them
    /// once the palette, `cmap` and `cdef` pass ([`box_layout`]). Where they
    /// faulted, `box_layout` gives that fault again before anything reads
    /// the lists. Where a read let them go, after an error every later read
    /// gives again before the metadata ([`Walks::release_lists`]), none
    /// needs them. The metadata refuses a read without them as
    /// [`Error::Inconsistent`] ([`read_before`]).
    fn walked_for<'a>(&self, bytes: &'a [u8]) -> Option<std::result::Result<Before<'a>, BoxFault>> {
        let walked = self.walked.as_ref()?;
        // What the walk read depends only on `bytes[..walked.at]` and on the
        // `jp2c` box there, which the type check and the sample cover. The
        // checks of the length and of where the box's contents start are
        // defense in depth, as for the main header ([`KeptMain`]): the bytes
        // fed only grow, so neither can differ here.
        //
        // [`KeptMain`]: crate::pipeline::header::KeptMain
        if self.len > bytes.len() {
            return None;
        }
        let mut boxes = Boxes::top_level(bytes, walked.at);
        let item = boxes.next()?.ok()?;
        let start = bytes
            .len()
            .checked_sub(boxes.rest().len() + item.payload.len());
        if &item.kind != b"jp2c"
            || start != Some(self.start)
            || crate::pipeline::header::sample_hash(&bytes[..walked.at]) != walked.sample
        {
            return None;
        }
        let read = match &walked.read {
            Ok(read) => read,
            Err(error) => return Some(Err(error.clone().into())),
        };
        let records = self.header.as_ref()?;
        let file_type = FileTypeBox::of_kept(&read.file_type, bytes)?;
        let scan = color::ColrScan::of_kept(&read.color, bytes)?;
        let mut header = Jp2Header::of_read(bytes, read.ihdr, read.ihdr_at, scan);
        if let Err(error) = header.adopt(records) {
            return Some(Err(error.into()));
        }
        let color = match color::read(&header) {
            Ok(color) => color,
            Err(error) => return Some(Err(error.into())),
        };
        Some(Ok(Before {
            file_type,
            header,
            color,
            other: Vec::new(),
            other_count: read.other_count,
            boxes,
            item,
        }))
    }

    /// Let go of the metadata's lists of the boxes before the codestream,
    /// after a read that ended in a final error before it reached the
    /// metadata ([`metadata()`]). The caller lets go of them only after an
    /// error that more bytes and other options do not lift, and that comes
    /// before the metadata in every read, so every later read gives it again
    /// and none needs them. The palette, `cmap` and `cdef` are kept, as they
    /// passed. Lists that hold records of the boxes after the codestream are
    /// kept whole, as the walk after it let go of those records.
    /// Only walks that keep what the walk read let go of them, as a later
    /// read takes that in place of the walk ([`Walks::walked_for`]).
    pub(crate) fn release_lists(&mut self) {
        if self.walked.is_none() {
            return;
        }
        if self.after.reported.records != 0 || self.after_box.reported.records != 0 {
            return;
        }
        for lists in [&mut self.after.reported, &mut self.after_box.reported] {
            *lists = Lists {
                layout: lists.layout.take(),
                ..Lists::default()
            };
        }
        self.before = None;
    }

    /// Whether [`fit`](Self::fit) keeps the walks.
    fn keeps_for(&self, start: usize, len: usize) -> bool {
        self.start == start && self.len <= len
    }

    /// Keep the walks only if they were kept for a `jp2c` box whose
    /// contents start at `start` of an input no longer than `len`.
    fn fit(&mut self, start: usize, len: usize) {
        if !self.keeps_for(start, len) {
            *self = Walks {
                start,
                ..Walks::default()
            };
        }
        self.len = len;
    }

    /// Whether the walk that finds where the codestream ends, over the
    /// `jp2c` box's contents `payload` alone, steps to a tile-part with
    /// `Psot = 0` ([`End::OpenLastPart`]).
    fn payload_ends_open(&mut self, payload: &[u8]) -> bool {
        let (len, walk) = self.payload.get_or_insert_default();
        if *len > payload.len() {
            *walk = EndWalk::default();
        }
        *len = payload.len();
        matches!(
            after::codestream_end_from(payload, walk),
            End::OpenLastPart(_)
        )
    }

    /// [`packets_end_at`] of `cut`, which starts at `start`, from what an
    /// earlier read found for a slice of the same length there under the
    /// same work limit: the same bytes, as the input only grows.
    fn packets_end_at(&mut self, cut: &[u8], tile: u16, packet_work: &WorkLimit) -> bool {
        if let Some((len, work, ends)) = &self.probe {
            if *len == cut.len() && work == packet_work {
                return *ends;
            }
        }
        let ends = packets_end_at(cut, tile, packet_work);
        self.probe = Some((cut.len(), packet_work.clone(), ends));
        ends
    }
}

/// Whether OpenJPEG reads the boxes after the codestream
/// ([`locate_codestream`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AfterRead {
    /// It does: every tile-part has a length, and the last ends at `EOC`.
    Yes,
    /// It never does, whatever bytes follow: the codestream steps to a
    /// tile-part with `Psot = 0`, which runs to the end of the file. The
    /// bytes the walk reads to get there are in, so no later byte changes
    /// it.
    Never,
    /// It never does, whatever bytes follow: the main header or the
    /// tile-part chain is broken on bytes the input holds ([`End::Broken`]),
    /// so OpenJPEG's walk cannot reach the boxes after it. The codestream is
    /// the `jp2c` box's payload.
    Broken,
    /// Not on the bytes in: the main header or the tile-part chain is cut
    /// short.
    NotYet,
}

/// The most code-blocks, and the most precincts, [`packets_end_at`] builds the
/// packet geometry for. Each costs a few hundred bytes of geometry and decode
/// state, so the geometry stays at a few MB. A larger tile is not walked. A
/// POC marker of more than one volume adds a bit per packet they reach, as
/// the decode's does: at most 2 MB, or 4 bytes per byte of tile data when
/// that is more, so for a file of several MB this part grows with the file.
/// A tile whose volumes reach more packets than that, where the decode would
/// keep per-precinct counts, is not walked (see `tier2::progression`).
const PROBE_GEOMETRY: usize = 1 << 14;

/// The most tiles, and the most components, a codestream may have for
/// [`packets_end_at`] to walk it. The tile list and the walked tile's header
/// cost a few hundred bytes per tile and per component, so these keep them
/// to about 2 MB.
const PROBE_TILES: usize = 1 << 12;
const PROBE_COMPONENTS: usize = 1 << 10;

/// The fewest visits [`packets_end_at`] may spend: packets read, steps over
/// code-blocks a packet header names no bit for, and points of the
/// progression order's loops (see [`crate::tier2::Meter`]). A
/// code-block entry that reads a bit is paid for by the header's bytes and
/// is not counted.
const PROBE_VISITS_MIN: u64 = 1 << 22;

/// The visits [`packets_end_at`] may spend per byte of the tile's data, when
/// that comes to more than [`PROBE_VISITS_MIN`].
const PROBE_VISITS_PER_BYTE: u64 = 8;

/// The visits [`packets_end_at`] may spend on a tile of `bytes` bytes of data.
fn probe_visits(bytes: u64) -> u64 {
    PROBE_VISITS_MIN.max(bytes.saturating_mul(PROBE_VISITS_PER_BYTE))
}

/// Whether the packets of `tile`, the tile of the `Psot = 0` tile-part, end
/// exactly at the end of `codestream`: its main header and tile-parts parse
/// and tier-2 walks the tile's packets (no tier-1). Tier-2 refuses bytes left
/// after the last packet and a tile-part that ends before its last packet, so
/// this holds only when the packets end exactly at the box's end.
///
/// That makes the box's end safe to use. OpenJPEG reads the tile-part on to
/// the end of the file, past the box: the same packets when the tile has 999
/// layers or fewer, then bytes it ignores (docs/openjpeg-departures.md,
/// "More than 999 layers"). Read that way here, the same
/// packets are followed by bytes left
/// after the last packet, which are refused, so reading to the end of the file
/// could never decode instead; a fault in tier-1 would be the same fault
/// either way. When the packets do not end there, the box ends inside the
/// codestream, and the bytes after it are tile data, not boxes.
///
/// The walk does not check that a POC sequence covers the tile: packets its
/// volumes leave out are not in the codestream, so they do not move where
/// the others end. The decode refuses such a tile wherever it ends.
///
/// The walk is bounded in every step, because `read_header` runs it too. A
/// codestream of more than [`PROBE_TILES`] (4096) tiles or
/// [`PROBE_COMPONENTS`] (1024) components, or of fewer than 14 bytes per
/// tile, is not walked, nor is a tile of more than [`PROBE_GEOMETRY`] (16384)
/// code-blocks or precincts. The walk stops after `max(2^22, 8 × the tile's
/// data bytes)` visits, counted as the decode's bound counts them (see
/// `tier2::decode_visits`). A packet header of one byte can step over each
/// row of code-blocks of its precinct, and a sweep can check
/// millions of positions that hold no packet, so without the bound a small
/// file could make this walk run for minutes. Only that tile's header is
/// resolved, not every tile's, which would cost `tiles × components`. Past
/// any bound the answer is `false`, so the codestream runs to the end of the
/// file, the rule for a `Psot = 0` tile-part that this check does not apply
/// to.
fn packets_end_at(codestream: &[u8], tile: u16, packet_work: &WorkLimit) -> bool {
    probe_packets(codestream, tile, packet_work).0
}

/// [`packets_end_at`], and the visits the walk spent.
fn probe_packets(codestream: &[u8], tile: u16, packet_work: &WorkLimit) -> (bool, u64) {
    let Ok(parsed) = crate::codestream::parse_header(codestream) else {
        return (false, 0);
    };
    // A tile needs a tile-part, of at least an SOT segment and an SOD (14
    // bytes), unless it holds no sample, so a codestream shorter than 14
    // bytes a tile is not walked: it is missing tiles, or most of its tiles
    // hold no sample, and either way its end is not looked for. Only the
    // walked tile's header is resolved: a fault in another one is found by
    // the decode, the same whichever end is used.
    let siz = &parsed.header.siz;
    let tiles = siz.num_tiles() as usize;
    if tiles > PROBE_TILES
        || siz.components.len() > PROBE_COMPONENTS
        || tiles.saturating_mul(14) > codestream.len()
    {
        return (false, 0);
    }
    let Ok(cs) = crate::codestream::split_tiles(codestream, parsed) else {
        return (false, 0);
    };
    // A tile that holds no sample may carry no tile-part, so the tile's
    // record is looked up by its index.
    let Some(index) = cs.tiles.iter().position(|t| t.index == u32::from(tile)) else {
        return (false, 0);
    };
    let (Some(data), Ok(header)) = (cs.tiles.get(index), cs.tile_header(index)) else {
        return (false, 0);
    };
    let bytes = (data.data.len() + data.packed_headers.len()) as u64;
    let meter = crate::tier2::Meter::new(packet_work.apply(probe_visits(bytes)));
    let mut budget = crate::tier2::Budget {
        precincts: PROBE_GEOMETRY,
        blocks: PROBE_GEOMETRY,
        // A POC sequence holds a bitmap wherever the decode could, sized by
        // the decode's bound for the same tile data, and past it gives up
        // rather than keep a set.
        poc_bitmap: crate::tier2::decode_visits(crate::codestream::tile_bytes(&cs)),
        poc_counts: false,
        // Volumes that leave out packets do not move where the packets they
        // reach end; the decode refuses them.
        poc_coverage: false,
        // Where the codestream ends must not depend on the decode options,
        // so the walk is the same at every reduction. Its geometry is held to
        // PROBE_GEOMETRY, so no dropped resolutions need charging here.
        reduction: 0,
        // Nor on the layer cap: every layer's packets are read either way.
        layers: None,
    };
    let ends = crate::tier2::decode_packets_within(&header, data, &mut budget, &meter).is_ok();
    (ends, meter.spent())
}

/// Read the file's palette and channel definition boxes (`pclr`, `cmap` and
/// `cdef`) and check their layout, which needs nothing from the codestream:
/// how many there are, their order and their payloads. OpenJPEG refuses
/// these as it reads `jp2h`, before the codestream. What the boxes say about
/// the components is checked with the plans ([`ChannelPlans::plan`]).
///
/// `kept` holds what an earlier read of the same input read of them
/// ([`Lists`]): the boxes are before the codestream, so a longer input holds
/// the same ones, and they are read once and shared from there. `before`
/// holds the lists a walk after the codestream that starts again starts
/// from ([`Walks::before`]), which keep it too. `fault` holds the fault such
/// a read found in them, which is given again the same way
/// ([`Walked::layout_fault`]).
pub(crate) fn box_layout(
    file: &Jp2File<'_>,
    kept: &mut Lists,
    before: &mut Option<Lists>,
    fault: &mut Option<Error>,
    keep: bool,
) -> Result<BoxLayout> {
    if let Some(layout) = &kept.layout {
        return Ok(layout.clone());
    }
    if let Some(error) = fault {
        return Err(error.clone());
    }
    let layout = layout::read(&file.header, is_jph(&file.file_type)).inspect_err(|error| {
        *fault = Some(error.clone());
    })?;
    // A clone shares the palette and the channel definitions.
    kept.layout = Some(layout.clone());
    if let Some(before) = before.as_mut().filter(|before| before.layout.is_none()) {
        before.layout = Some(layout.clone());
    }
    // The boxes before the codestream pass, so where the lists are `keep`
    // for later reads, what the metadata reports of them is read now, once,
    // and `before` keeps it for a later read, which walks none of them
    // ([`Walks::walked_for`]). A read that keeps nothing leaves this to the
    // metadata, which a later fault spares it. That read needs nothing from
    // the codestream, and fails only on an internal inconsistency, or where
    // the read took what an earlier walk read and holds no box to read,
    // which the metadata then meets itself.
    if keep && before.is_none() && kept.other.is_none() && read_before(file, kept).is_ok() {
        *before = Some(kept.clone());
    }
    Ok(layout)
}

/// Hold `ihdr` to the codestream: `HEIGHT` and `WIDTH` must equal the SIZ image
/// area (I.5.3.1), as OpenJPEG requires. `NC` is not held to `Csiz`: OpenJPEG
/// lets the codestream decide the image, and the palette's `cmap` and the
/// channel definitions are checked against the codestream's components.
pub(crate) fn check_against_siz(header: &Jp2Header<'_>, siz: &Siz) -> Result<()> {
    let ihdr = &header.ihdr;
    let (width, height) = siz.image_extent_at(0);
    if (ihdr.width, ihdr.height) != (width, height) {
        return Err(Error::file_format(format!(
            "`ihdr` declares a {}x{} image but the codestream's `SIZ` declares {width}x{height}",
            ihdr.width, ihdr.height
        )));
    }
    Ok(())
}

/// What the header boxes do to a file's channels, worked out from the boxes
/// and the codestream's main header before any tile is decoded: the palette,
/// then the channel definitions over the palette's output channels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChannelPlans {
    palette: PalettePlan,
    channels: ChannelPlan,
    /// The `cdef` entries as written, when the file has a `cdef`, shared
    /// with the [`BoxLayout`] they were read into.
    definitions: Option<MetadataList<ChannelDefinitionEntry>>,
}

impl ChannelPlans {
    /// Plan the channels for a decode at `reduction` resolution levels down,
    /// holding a palette's expanded channels to `cap` samples. `siz` is the
    /// codestream's SIZ with its image area cut to what the decode returns
    /// (the selection's area), as the expansion covers only that.
    /// `layout` is the boxes as [`box_layout`] read them, which checked
    /// their layout first, so its first fault in file order is the one
    /// reported, as OpenJPEG reads the boxes. The plans share the boxes
    /// with it.
    pub(crate) fn plan(
        layout: &BoxLayout,
        siz: &Siz,
        reduction: u8,
        cap: crate::samples::Cap,
        raw_channels: bool,
    ) -> Result<Self> {
        let palette = palette::plan(layout.palette.as_ref(), siz, reduction, cap, raw_channels)?;
        let count = palette.output_count(siz);
        let channels = channels::plan(layout.cdef.as_ref(), count, raw_channels)?;
        Ok(ChannelPlans {
            palette,
            channels,
            definitions: layout.cdef.clone(),
        })
    }

    /// The output channels' formats, in output order: the palette's output,
    /// then placed by the channel definitions.
    pub(crate) fn outputs(&self, siz: &Siz, reduction: u8) -> Result<Vec<ComponentInfo>> {
        self.channels
            .apply(self.palette.output_channels(siz, reduction))
    }

    /// Build the output channels from the decoded components.
    pub(crate) fn apply(&self, components: Vec<Component>) -> Result<Vec<Component>> {
        self.channels.apply(self.palette.apply(components)?)
    }
}

/// The file's metadata, from its boxes and the channel plans alone: no
/// sample is needed. Without a `cdef`, the color space's channels start as
/// colors `1..=N` and the rest as unspecified; the palette and channel plans
/// relabel them. `siz` is the codestream's.
///
/// `kept` is what an earlier read of the same input, no longer than this
/// one, reported from the same walk after the codestream ([`Lists`]), or
/// empty: its lists are shared, and only the boxes the walk recorded since
/// are read, then kept there too, as are the `ftyp` and the `colr` boxes,
/// read once. Empty, the boxes before the codestream are read first, apart,
/// and `before` keeps the lists as they stand then, for a walk after the
/// codestream that starts again to start from ([`Walks::reported`]). With
/// `open_last` off, a last box of length 0 after the codestream, whose
/// contents grow with the input, is left out; with it on, it is reported
/// after the kept lists, and not kept.
pub(crate) fn metadata(
    file: &Jp2File<'_>,
    plans: &ChannelPlans,
    siz: &Siz,
    kept: &mut Lists,
    before: &mut Option<Lists>,
    open_last: bool,
) -> Result<Jp2Metadata> {
    let after = file.after_box();
    if kept.other.is_some_and(|other| other != file.other_count) {
        return Err(Error::inconsistent(
            "the boxes before the codestream differ from those kept",
        ));
    }
    if kept.other.is_none() {
        // A read that took what an earlier walk read has no box here to
        // read, and `read_before` refuses it. The walks hold the lists for
        // such a read: only an error that every later read gives again,
        // before it gets here, lets go of them ([`Walks::release_lists`]).
        read_before(file, kept)?;
        *before = Some(kept.clone());
    }
    // An `asoc` of length 0 is not read (see [`asoc`]): it is counted
    // whatever bytes follow, so every read counts it alike.
    let open_asoc = after.last_kind() == Some(*b"asoc");
    let open = after
        .open_last()
        .filter(|_| open_last)
        .filter(|_| !open_asoc);
    let done = kept.records;
    let built = Copier::twice(|copier| {
        let mut whole = Passthrough::of(kept);
        passthrough(after.whole_from(done)?, copier, &mut whole)?;
        let mut open_boxes = Passthrough {
            rreq_seen: whole.rreq_seen,
            ..Passthrough::default()
        };
        passthrough(open.into_iter().map(Ok), copier, &mut open_boxes)?;
        Ok::<_, Error>((whole, open_boxes))
    })?;
    let (whole, open) = built;
    kept.records = after.recorded();
    kept.xml = whole.xml.finish();
    kept.uuid = whole.uuid.finish();
    kept.ipr = whole.ipr.finish();
    kept.uuid_info = whole.uuid_info.finish();
    kept.asoc = whole.asoc.entries.finish();
    kept.asoc_left_out = whole.asoc.left_out;
    if kept.rreq.is_none() && whole.rreq_seen {
        kept.rreq = Some(whole.rreq);
    }
    // A clone shares the list: a later call reads no `colr` again.
    let (color_specifications, icc) = kept
        .colr
        .clone()
        .ok_or_else(|| Error::inconsistent("no `colr` specifications read"))?;
    let color = match &file.color {
        color::Declared::Space(space) => space.clone(),
        color::Declared::Icc(_) => ColorSpace::RestrictedIcc(
            icc.and_then(|at| color_specifications.get(at))
                .map(|spec| spec.payload.clone())
                .ok_or_else(|| {
                    Error::inconsistent("the ICC profile is not the payload of a `colr` box")
                })?,
        ),
    };
    let ihdr = &file.header.ihdr;
    let mut metadata = Jp2Metadata {
        channels: color_channels(plans.palette.output_count(siz), &color)?,
        color,
        palette_applied: false,
        palette: None,
        channel_mapping: None,
        channel_definitions: plans.definitions.clone(),
        resolution: resolution::read(&file.header),
        xml: with_open(&kept.xml, open.xml),
        uuid: with_open(&kept.uuid, open.uuid),
        ipr: with_open(&kept.ipr, open.ipr),
        uuid_info: with_open(&kept.uuid_info, open.uuid_info),
        asoc_xml: AsocXml {
            entries: kept.asoc.clone(),
            left_out: kept.asoc_left_out.saturating_add(usize::from(open_asoc)),
        },
        image_header: ImageHeader {
            compression: ihdr.compression,
            unknown_color_space: ihdr.unknown_colorspace,
            ipr_flag: ihdr.ipr,
        },
        color_specifications,
        // A clone shares the compatibility list.
        file_type: kept
            .file_type
            .clone()
            .ok_or_else(|| Error::inconsistent("no `ftyp` read"))?,
        // A clone shares the masks and the lists.
        reader_requirements: kept.rreq.clone().flatten().or(open.rreq),
    };
    plans.palette.describe(&mut metadata);
    plans.channels.describe(&mut metadata);
    Ok(metadata)
}

/// Read into the empty `kept` what the metadata reports of the boxes before
/// the codestream: the `ftyp`, the `colr` boxes, and the top-level boxes
/// [`passthrough`] collects.
fn read_before(file: &Jp2File<'_>, kept: &mut Lists) -> Result<()> {
    let Jp2File {
        file_type,
        header,
        color,
        other,
        other_count,
        ..
    } = file;
    let other_count = *other_count;
    // A header taken from what an earlier walk read holds none of these
    // boxes to read ([`Walks::walked_for`]). Both halves are needed: a
    // `jp2h` with no `colr` records none either way, so only the count tells
    // such a read from one of a file with none of these boxes.
    if other.len() != other_count || !header.colr_recorded() {
        return Err(Error::inconsistent(
            "the boxes before the codestream were walked, not kept",
        ));
    }
    let (colr, whole) = Copier::twice(|copier| {
        let colr = color_specifications(header, color, copier)?;
        let mut whole = Passthrough::default();
        passthrough(other.iter().copied().map(Ok), copier, &mut whole)?;
        Ok::<_, Error>((colr, whole))
    })?;
    kept.colr = Some(colr);
    kept.file_type = Some(file_type.to_metadata());
    kept.other = Some(other_count);
    kept.xml = whole.xml.finish();
    kept.uuid = whole.uuid.finish();
    kept.ipr = whole.ipr.finish();
    kept.uuid_info = whole.uuid_info.finish();
    kept.asoc = whole.asoc.entries.finish();
    kept.asoc_left_out = whole.asoc.left_out;
    if whole.rreq_seen {
        kept.rreq = Some(whole.rreq);
    }
    Ok(())
}

/// `list` with the items of `open` after its own, sharing them.
fn with_open<T: Clone>(list: &MetadataList<T>, open: Extender<T>) -> MetadataList<T> {
    let mut list = list.clone();
    list.extend(open.finish().iter().cloned());
    list
}

/// The metadata boxes [`passthrough`] collects, after those of the lists
/// it starts from.
#[derive(Default)]
struct Passthrough {
    xml: Extender<XmlBox>,
    uuid: Extender<UuidBox>,
    ipr: Extender<IprBox>,
    uuid_info: Extender<UuidInfo>,
    /// The `xml ` boxes inside the `asoc` boxes, and the counts the bounds
    /// keep (see [`asoc`]).
    asoc: asoc::Collected,
    /// Whether the first `rreq` has been met, among the boxes or in the
    /// lists they start from: a later one is not read.
    rreq_seen: bool,
    /// The first `rreq`, when it is among the boxes and well formed.
    rreq: Option<ReaderRequirements>,
}

impl Passthrough {
    /// The lists `kept` holds, to collect more after them.
    fn of(kept: &Lists) -> Self {
        Passthrough {
            xml: Extender::of(kept.xml.clone()),
            uuid: Extender::of(kept.uuid.clone()),
            ipr: Extender::of(kept.ipr.clone()),
            uuid_info: Extender::of(kept.uuid_info.clone()),
            asoc: asoc::Collected {
                entries: Extender::of(kept.asoc.clone()),
                // Every `xml ` box taken into kept lists is in them.
                taken: kept.asoc.len(),
                left_out: kept.asoc_left_out,
            },
            rreq_seen: kept.rreq.is_some(),
            rreq: None,
        }
    }
}

/// Collect into `out` the `xml `, `uuid`, `jp2i` and `uinf` boxes of
/// `items`, each kind in file order, and the first `rreq` unless `out`
/// has met one. The metadata reads them over the top-level boxes before the
/// codestream, then those after it. A `uuid` box too short for its 16-byte
/// identifier is skipped, and so is a malformed `uinf` (see [`uuid_info`]);
/// a malformed first `rreq` gives `None` (see [`rreq`]). Every copy is of
/// bytes in the input, so together they are bounded by its length. While
/// `copier` only measures, nothing is collected.
fn passthrough<'a>(
    items: impl Iterator<Item = Result<Jp2Box<'a>>>,
    copier: &mut Copier<'a>,
    out: &mut Passthrough,
) -> Result<()> {
    let keeps = copier.keeps();
    for item in items {
        let item = item?;
        match &item.kind {
            b"xml " => {
                let payload = copier.copy(item.payload);
                if keeps {
                    out.xml.push(XmlBox { payload });
                }
            }
            b"uuid" => {
                if let Some((id, payload)) = item.payload.split_first_chunk::<16>() {
                    let payload = copier.copy(payload);
                    if keeps {
                        out.uuid.push(UuidBox { id: *id, payload });
                    }
                }
            }
            b"jp2i" => {
                let payload = copier.copy(item.payload);
                if keeps {
                    out.ipr.push(IprBox { payload });
                }
            }
            b"uinf" => {
                let info = uuid_info::parse(item.payload, keeps, |location| copier.copy(location));
                if let Some(info) = info.filter(|_| keeps) {
                    out.uuid_info.push(info);
                }
            }
            b"asoc" => asoc::read(item.payload, copier, &mut out.asoc),
            b"rreq" if !out.rreq_seen => {
                out.rreq_seen = true;
                out.rreq = rreq::read(item.payload, copier);
            }
            _ => {}
        }
    }
    Ok(())
}

/// Every `colr` the header holds, in read order, split into its three header
/// bytes and the rest, and which of them holds the ICC profile the file
/// declares ([`Jp2File::color`]), if it does. [`color::read`] has refused a
/// box under 3 bytes, so none is dropped. An ICC profile is the rest of the
/// first usable `colr`, so the color space shares that box's payload.
fn color_specifications<'a>(
    header: &Jp2Header<'a>,
    color: &color::Declared<'a>,
    copier: &mut Copier<'a>,
) -> Result<(MetadataList<ColorSpecification>, Option<usize>)> {
    let mut icc = None;
    let colrs = header.colr();
    // The measure pass builds nothing.
    let mut specifications = Extender::default();
    let bodies = colrs.into_iter().filter_map(|body| {
        let (&[method, precedence, approximation], rest) = body.split_first_chunk()?;
        Some((method, precedence, approximation, rest))
    });
    for (at, (method, precedence, approximation, rest)) in bodies.enumerate() {
        if let color::Declared::Icc(profile) = *color {
            if icc.is_none() && core::ptr::eq(profile, rest) {
                icc = Some(at);
            }
        }
        let payload = copier.copy(rest);
        // While measuring, only the copies count.
        if copier.keeps() {
            specifications.push(ColorSpecification {
                method,
                precedence,
                approximation,
                payload,
            });
        }
    }
    Ok((specifications.finish(), icc))
}

/// The number of colors in a color space: the colors a channel can be
/// associated with in I.5.3.6. Part 1 (Table I.10) defines enumerated values
/// 16, 17 and 18; the others are those of ISO/IEC 15444-2 Table M.25. `None`
/// when the space is unknown, the enumerated value is not listed, or the ICC
/// profile is too short to name its color space, so the count cannot be
/// given.
fn color_count(color: &ColorSpace) -> Option<usize> {
    match color {
        // `color.rs` maps enumerated 16, 17 and 18 to `Srgb`, `Grayscale`
        // and `Sycc`, so they never reach the `Enumerated` arm.
        ColorSpace::Grayscale => Some(1),
        ColorSpace::Srgb | ColorSpace::Sycc => Some(3),
        ColorSpace::Enumerated(value) => match value {
            // Bi-level (0, 15).
            0 | 15 => Some(1),
            // YCbCr (1, 3, 4), PhotoYCC, CMY, CIELab, CIEJab, e-sRGB,
            // ROMM-RGB, YPbPr (22, 23) and e-sYCC.
            1 | 3 | 4 | 9 | 11 | 14 | 19..=24 => Some(3),
            // CMYK, YCCK.
            12 | 13 => Some(4),
            _ => None,
        },
        ColorSpace::RestrictedIcc(profile) => {
            // The data color space is the signature at byte 16 of the header.
            match profile.get(16..20)? {
                b"GRAY" => Some(1),
                b"RGB " | b"YCbr" | b"Lab " | b"Luv " | b"XYZ " | b"Yxy " | b"HSV " | b"HLS "
                | b"CMY " => Some(3),
                b"CMYK" => Some(4),
                // `nCLR`: n colors for n in 2 to 15, as one upper-case hex
                // digit (ICC.1 Table 19).
                [d @ (b'2'..=b'9' | b'A'..=b'F'), b'C', b'L', b'R'] => {
                    char::from(*d).to_digit(16).map(|n| n as usize)
                }
                _ => None,
            }
        }
        ColorSpace::Unknown => None,
    }
}

/// The channel definitions of a file without `cdef`. With no `cdef`, I.5.3.6
/// takes the channels to be the color space's colors in order (channel `i`
/// is color `i + 1`). The first [`color_count`] channels are labeled so; a
/// file with more channels than colors breaks that, so the channels past
/// them have no defined meaning and are `Unspecified` with no association.
/// When the count is unknown every channel is labeled a color.
fn color_channels(count: usize, color: &ColorSpace) -> Result<Vec<ChannelDefinition>> {
    let colors = color_count(color).unwrap_or(count);
    (0..count)
        .map(|i| {
            if i >= colors {
                return Ok(ChannelDefinition {
                    kind: ChannelType::Unspecified,
                    association: Association::None,
                });
            }
            let color = u16::try_from(i + 1).map_err(|_| {
                Error::inconsistent(format!("{count} channels exceed the `u16` color index"))
            })?;
            Ok(ChannelDefinition {
                kind: ChannelType::Color,
                association: Association::Color(color),
            })
        })
        .collect()
}

/// Plan the sRGB output step ([`ColorOutput::Srgb`](crate::ColorOutput::Srgb))
/// from the file's color space and the planned output channels, before any
/// tile is decoded. The output is held to `cap` samples.
pub(crate) fn plan_srgb(
    metadata: &Jp2Metadata,
    plans: &ChannelPlans,
    siz: &Siz,
    reduction: u8,
    cap: crate::samples::Cap,
    memo: &mut IccMemo,
) -> Result<SrgbPlan> {
    srgb::plan(
        &metadata.color,
        &metadata.channels,
        &plans.outputs(siz, reduction)?,
        siz,
        reduction,
        cap,
        memo,
    )
}
