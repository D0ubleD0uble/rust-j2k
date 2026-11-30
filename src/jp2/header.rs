//! The File Type box (I.5.2) and the JP2 Header superbox (I.5.3) with its
//! Image Header box (I.5.3.1).
//!
//! `ihdr` is parsed here because the codestream cannot be checked against the
//! file without it. The other `jp2h` children are kept as raw slices, in file
//! order, for the code that interprets them.

use super::BoxFault;
use super::boxes::{Boxes, Jp2Box, type_name};
use super::list::Extender;
use super::metadata::FileType;
use crate::{Error, Result};
use std::sync::Arc;

/// The brand and compatibility code of a JP2 file.
const JP2_BRAND: [u8; 4] = *b"jp2 ";

/// The brand and compatibility code of a JPH file (ISO/IEC 15444-15 D.3).
const JPH_BRAND: [u8; 4] = *b"jph ";

/// A File Type box (`ftyp`, I.5.2) as the file holds it: its fields, with the
/// compatibility list left in the input. It is read once into the metadata's
/// [`FileType`] ([`FileTypeBox::to_metadata`]), so a walk of the boxes
/// copies nothing of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileTypeBox<'a> {
    /// `BR`: the brand.
    pub(crate) brand: [u8; 4],
    /// `MinV`: the minor version.
    pub(crate) minor_version: u32,
    /// `CLi`: the compatibility codes, whole 4-byte codes.
    pub(crate) compatibility: &'a [u8],
    /// Whether `jph ` is the brand or in the list ([`is_jph`]).
    jph: bool,
}

impl FileTypeBox<'_> {
    /// The compatibility codes, in box order.
    fn codes(&self) -> impl Iterator<Item = [u8; 4]> + '_ {
        self.compatibility
            .chunks_exact(4)
            .map(|code| [code[0], code[1], code[2], code[3]])
    }

    /// The box's fields, as the metadata reports them.
    pub(crate) fn to_metadata(self) -> FileType {
        let mut compatibility = Extender::default();
        for code in self.codes() {
            compatibility.push(code);
        }
        FileType {
            brand: self.brand,
            minor_version: self.minor_version,
            compatibility: compatibility.finish(),
        }
    }
}

/// Check a File Type box: `BR` (4 bytes), `MinV` (4 bytes), then any number of
/// 4-byte compatibility codes. A file is read only if `jp2 ` or `jph ` is its
/// brand or in its compatibility list (I.5.2, ISO/IEC 15444-15 D.3); anything
/// else is a JPX, JPM or MJ2 file that claims neither, and is
/// [`Error::Unsupported`]. Returns the box's fields, allocating nothing.
pub(crate) fn check_file_type<'a>(ftyp: &Jp2Box<'a>) -> Result<FileTypeBox<'a>> {
    let payload = ftyp.payload;
    if payload.len() < 8 || !payload.len().is_multiple_of(4) {
        return Err(Error::file_format(format!(
            "the `ftyp` box holds {} bytes; it needs a brand, a version, and whole \
             4-byte compatibility codes",
            payload.len()
        )));
    }
    let mut file_type = FileTypeBox {
        brand: [payload[0], payload[1], payload[2], payload[3]],
        minor_version: u32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]),
        // Whole 4-byte codes, as checked above, so nothing is dropped.
        compatibility: &payload[8..],
        jph: false,
    };
    // One pass over the list for both codes.
    let (mut jp2, mut jph) = (file_type.brand == JP2_BRAND, file_type.brand == JPH_BRAND);
    for code in file_type.codes() {
        jp2 |= code == JP2_BRAND;
        jph |= code == JPH_BRAND;
    }
    file_type.jph = jph;
    if !jp2 && !jph {
        return Err(Error::unsupported(format!(
            "file brand `{}` without `jp2 ` or `jph ` compatibility (a JPX, JPM or MJ2 \
             file that does not claim to be readable as JP2 or JPH)",
            type_name(file_type.brand)
        )));
    }
    Ok(file_type)
}

/// Whether a file is a JPH file: `jph ` is its brand or in its
/// compatibility list (ISO/IEC 15444-15 D.3).
pub(crate) fn is_jph(file_type: &FileTypeBox<'_>) -> bool {
    file_type.jph
}

/// The most components `ihdr` may declare: `NC` is 1..=16384 (I.5.3.1), the
/// same range as the codestream's `Csiz`.
const MAX_COMPONENTS: u16 = 16384;

/// The Image Header box (I.5.3.1), 14 bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Ihdr {
    /// `HEIGHT`: the image area height.
    pub(crate) height: u32,
    /// `WIDTH`: the image area width.
    pub(crate) width: u32,
    /// `NC`: the number of components. Only `bpcc` is held to it; the
    /// codestream's `Csiz` decides the image, as in OpenJPEG.
    pub(crate) components: u16,
    /// `BPC`: bit depth minus one and sign, or 255 when `bpcc` gives the
    /// depths per component. Read, not used: SIZ is the truth for depth.
    pub(crate) bits_per_component: u8,
    /// `C`: the compression type, 7 for JPEG 2000.
    pub(crate) compression: u8,
    /// `UnkC`: 1 when the color space is unknown.
    pub(crate) unknown_colorspace: u8,
    /// `IPR`: 1 when the file holds an intellectual property box.
    pub(crate) ipr: u8,
}

impl Ihdr {
    fn parse(payload: &[u8]) -> Result<Self> {
        let &[h0, h1, h2, h3, w0, w1, w2, w3, n0, n1, bpc, c, unk_c, ipr] = payload else {
            return Err(Error::file_format(format!(
                "the `ihdr` box holds {} bytes, not 14",
                payload.len()
            )));
        };
        let (height, width) = (
            u32::from_be_bytes([h0, h1, h2, h3]),
            u32::from_be_bytes([w0, w1, w2, w3]),
        );
        let components = u16::from_be_bytes([n0, n1]);
        // OpenJPEG's `opj_jp2_read_ihdr` limits, checked as the box is read.
        if height == 0 || width == 0 || components == 0 {
            return Err(Error::file_format(format!(
                "the `ihdr` box declares a {width}x{height} image of {components} components; \
                 none may be 0"
            )));
        }
        if components > MAX_COMPONENTS {
            return Err(Error::file_format(format!(
                "the `ihdr` box declares {components} components; a file holds at most \
                 {MAX_COMPONENTS}"
            )));
        }
        Ok(Ihdr {
            height,
            width,
            components,
            bits_per_component: bpc,
            compression: c,
            unknown_colorspace: unk_c,
            ipr,
        })
    }
}

/// The `jp2h` children other than `ihdr` that this reader reads (I.4: a reader
/// ignores the boxes it does not know).
const READ: [[u8; 4]; 6] = [*b"bpcc", *b"colr", *b"pclr", *b"cmap", *b"cdef", *b"res "];

/// A header box the header reads: its type and where its contents sit in
/// the input, so that a record holds no borrow of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Child {
    kind: [u8; 4],
    start: usize,
    end: usize,
}

/// The records of the header boxes a walk of the boxes before the
/// codestream made, apart from the input: what [`super::Walks`] keeps, so
/// that a later walk of a longer input with the same `jp2c` start, whose
/// boxes before the codestream are the same, makes none again
/// ([`Jp2Header::adopt`]). A clone shares the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Records {
    /// [`Jp2Header::ihdr_at`].
    ihdr_at: usize,
    /// The records, in read order, or `None` for none.
    children: Option<Arc<Vec<Child>>>,
    /// Where the last of them ends in the input.
    end: usize,
}

#[cfg(test)]
impl Records {
    /// How many records there are, and the room their list holds.
    pub(crate) fn len_and_capacity(&self) -> (usize, usize) {
        self.children
            .as_ref()
            .map_or((0, 0), |children| (children.len(), children.capacity()))
    }

    /// Whether `header` shares these records' list.
    pub(crate) fn shared_by(&self, header: &Jp2Header<'_>) -> bool {
        match (&self.children, &header.children) {
            (Some(kept), Some(held)) => Arc::ptr_eq(kept, held),
            _ => false,
        }
    }
}

/// The JP2 Header box's contents: `ihdr` parsed, every other child it reads
/// recorded in one list in the order OpenJPEG reads them. Repeats are kept
/// too, so the code that reads a box can apply its own rule (the first
/// `colr` wins; a second `pclr` is an error).
///
/// The order matters because OpenJPEG runs a box's handler as it meets the
/// box, and a handler can depend on the ones before it (`bpcc` is checked
/// against the component count `ihdr` sets). The list is in file order: the
/// children of each `jp2h` box before the codestream, with the header boxes
/// found misplaced at the top level after the first `jp2h` (see
/// [`Jp2Header::add_misplaced`]) between them where they sit. [`Jp2Header::ihdr_at`]
/// says where the first `ihdr` sat in it. [`Jp2Header::children`] gives
/// the boxes, and the per-type accessors ([`Jp2Header::colr`] and the like)
/// the payloads of one type, in that order.
///
/// Each record is a type and a range of the input, 24 bytes, shared
/// through an `Arc`, so the records outlive the input ([`Records`]).
#[derive(Clone)]
pub(crate) struct Jp2Header<'a> {
    /// The first `ihdr` read; later ones are ignored.
    pub(crate) ihdr: Ihdr,
    /// How many entries of `children` come before the first `ihdr` in read
    /// order.
    pub(crate) ihdr_at: usize,
    /// The input the records' ranges are of.
    input: &'a [u8],
    /// Every child other than `ihdr` of a type in [`READ`], in read order,
    /// or `None` for none. Other children are skipped without a record, so
    /// padding of such boxes holds no memory.
    children: Option<Arc<Vec<Child>>>,
    /// Whether the walk records the boxes. Where it does not, the boxes
    /// are still walked and checked, and the records come from an earlier
    /// walk ([`Jp2Header::adopt`]), or are not needed.
    record: bool,
}

/// The header as it reads: `ihdr` and the children, each as a box with its
/// payload. Whether this walk made the records is left out, as it does not
/// change what the header holds.
impl core::fmt::Debug for Jp2Header<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Jp2Header")
            .field("ihdr", &self.ihdr)
            .field("ihdr_at", &self.ihdr_at)
            .field("children", &DebugChildren(self))
            .finish()
    }
}

/// [`Jp2Header::children`] as a list, for its `Debug`.
struct DebugChildren<'h, 'a>(&'h Jp2Header<'a>);

impl core::fmt::Debug for DebugChildren<'_, '_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_list().entries(self.0.children()).finish()
    }
}

impl<'a> Jp2Header<'a> {
    /// Read the first `jp2h` box, whose contents `payload` start at `at` of
    /// `input`, recording its children if `record` is set. A fault is open
    /// ([`BoxFault::open`]) where more bytes at the end of `payload` can
    /// change it.
    pub(crate) fn parse(
        input: &'a [u8],
        at: usize,
        payload: &'a [u8],
        record: bool,
    ) -> core::result::Result<Self, BoxFault> {
        let header = Jp2Header {
            ihdr: Ihdr::default(),
            ihdr_at: 0,
            input,
            children: None,
            record,
        };
        header.read(at, payload, false)
    }

    /// A header with `ihdr` and no other child, recording none: what a
    /// later `jp2h` is checked against, as its checks depend only on
    /// whether an `ihdr` is known (see [`read`](Self::read)).
    pub(crate) fn of_ihdr(ihdr: Ihdr) -> Self {
        Jp2Header {
            ihdr,
            ihdr_at: 0,
            input: &[],
            children: None,
            record: false,
        }
    }

    /// Read a later `jp2h` box, whose contents `payload` start at `at` of
    /// the input, into this header. OpenJPEG merges a second `jp2h` this
    /// way: its `ihdr` is ignored and its other children are applied, so
    /// they are appended here and meet the same checks.
    pub(crate) fn merge(
        self,
        at: usize,
        payload: &'a [u8],
    ) -> core::result::Result<Self, BoxFault> {
        self.read(at, payload, true)
    }

    /// Take a header box found at the top level after the first `jp2h`,
    /// whose contents start at `at` of the input. OpenJPEG reads such a box
    /// as though it were inside `jp2h` ("read anyway, we already have
    /// jp2h"), so it is recorded the same way; a misplaced `ihdr` is ignored
    /// like any later one. Returns `false` for a box that is not a `jp2h`
    /// child type, which the caller keeps as a top-level box.
    pub(crate) fn add_misplaced(&mut self, item: Jp2Box<'a>, at: usize) -> bool {
        match &item.kind {
            b"ihdr" => true,
            b"bpcc" | b"colr" | b"pclr" | b"cmap" | b"cdef" => {
                self.push(item, at);
                true
            }
            _ => false,
        }
    }

    /// Record `item`, whose contents start at `at` of the input, if this
    /// header records.
    fn push(&mut self, item: Jp2Box<'a>, at: usize) {
        if self.record {
            let child = Child {
                kind: item.kind,
                start: at,
                end: at.saturating_add(item.payload.len()),
            };
            Arc::make_mut(self.children.get_or_insert_default()).push(child);
        }
    }

    /// The records, apart from the input, for a later walk to take
    /// ([`adopt`](Self::adopt)). They are kept for as long as the walks
    /// are, so the list is shrunk to fit first, and then shared.
    pub(crate) fn records(&mut self) -> Records {
        if let Some(children) = self.children.as_mut().and_then(Arc::get_mut) {
            children.shrink_to_fit();
        }
        Records {
            ihdr_at: self.ihdr_at,
            end: self
                .children
                .iter()
                .flat_map(|children| children.iter())
                .map(|child| child.end)
                .max()
                .unwrap_or(0),
            children: self.children.clone(),
        }
    }

    /// Take the records an earlier walk made of the same boxes
    /// ([`records`](Self::records)), sharing them, in place of the none this
    /// walk made. The boxes are the same where the walks were kept, for one
    /// `jp2c` start of an input that only grows; records past the end of
    /// this input are [`Error::Inconsistent`].
    pub(crate) fn adopt(&mut self, records: &Records) -> Result<()> {
        if records.end > self.input.len() {
            return Err(Error::inconsistent(
                "the kept header boxes run past the end of the input",
            ));
        }
        self.ihdr_at = records.ihdr_at;
        self.children = records.children.clone();
        Ok(())
    }

    /// Walk one `jp2h` box's children, those of `payload`, which starts at
    /// `at` of the input; `later` is whether a `jp2h` was read before, whose
    /// `ihdr` this header holds. Every `jp2h` box must hold an `ihdr` of 14
    /// bytes, anywhere among its children (OpenJPEG requires both and
    /// nothing more); only the first `ihdr` of the file is parsed.
    ///
    /// The children are read in order and the first fault ends the walk, so
    /// a fault of a child held whole is final: more bytes at the end of
    /// `payload` change neither it nor the children before it. A child cut
    /// short by the end of `payload`, and a missing `ihdr`, which a later
    /// child may be, are open.
    fn read(
        mut self,
        at: usize,
        payload: &'a [u8],
        later: bool,
    ) -> core::result::Result<Self, BoxFault> {
        let mut known = later;
        let mut has_ihdr = false;
        // How many records come, or would, before the next child.
        let mut count = self.count();
        let mut boxes = Boxes::children(payload, "the `jp2h` box");
        while let Some(child) = boxes.next() {
            let child = child.map_err(|error| BoxFault {
                error,
                open: boxes.cut_short(),
            })?;
            if &child.kind == b"ihdr" {
                has_ihdr = true;
                if !known {
                    self.ihdr = Ihdr::parse(child.payload)?;
                    self.ihdr_at = count;
                    known = true;
                }
            } else if READ.contains(&child.kind) {
                let start = at.saturating_add(boxes.payload_start(&child));
                self.push(child, start);
                count += 1;
            }
        }
        if known && has_ihdr {
            Ok(self)
        } else {
            Err(BoxFault {
                error: Error::file_format("a `jp2h` box has no `ihdr` box"),
                open: true,
            })
        }
    }

    /// How many records the header holds.
    pub(crate) fn count(&self) -> usize {
        self.children.as_ref().map_or(0, |children| children.len())
    }

    /// Every recorded child, in read order.
    pub(crate) fn children(&self) -> impl Iterator<Item = Jp2Box<'a>> + '_ {
        let input = self.input;
        self.children
            .iter()
            .flat_map(|children| children.iter())
            .map(move |child| Jp2Box {
                kind: child.kind,
                // In range: `adopt` checks the records against the input.
                payload: input.get(child.start..child.end).unwrap_or_default(),
            })
    }

    /// The payloads of the children of one type, in read order.
    fn payloads(&self, kind: [u8; 4]) -> impl Iterator<Item = &'a [u8]> + '_ {
        self.children()
            .filter(move |child| child.kind == kind)
            .map(|child| child.payload)
    }

    /// Colour Specification boxes (I.5.3.3).
    pub(crate) fn colr(&self) -> impl Iterator<Item = &'a [u8]> + '_ {
        self.payloads(*b"colr")
    }

    /// Palette boxes (I.5.3.4).
    pub(crate) fn pclr(&self) -> impl Iterator<Item = &'a [u8]> + '_ {
        self.payloads(*b"pclr")
    }

    /// Component Mapping boxes (I.5.3.5).
    pub(crate) fn cmap(&self) -> impl Iterator<Item = &'a [u8]> + '_ {
        self.payloads(*b"cmap")
    }

    /// Channel Definition boxes (I.5.3.6).
    pub(crate) fn cdef(&self) -> impl Iterator<Item = &'a [u8]> + '_ {
        self.payloads(*b"cdef")
    }

    /// Bits Per Component boxes (I.5.3.2).
    #[cfg(test)]
    pub(crate) fn bpcc(&self) -> Vec<&'a [u8]> {
        self.payloads(*b"bpcc").collect()
    }

    /// Resolution superboxes (I.5.3.7), read by [`super::resolution`].
    pub(crate) fn res(&self) -> impl Iterator<Item = &'a [u8]> + '_ {
        self.payloads(*b"res ")
    }
}
