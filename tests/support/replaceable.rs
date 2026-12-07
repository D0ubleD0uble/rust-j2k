//! Whether more bytes can change what `read_header_with` gives on a JP2
//! prefix: [`replaceable`] tries suffixes that complete the box or
//! tile-part the input ends inside and then put a box at fault after the
//! codestream, and stands in for one too long to build, under the sample
//! limit of the longest such suffix ([`grown`]). The `header_split`
//! fuzz target's oracle (`header_oracle.rs`) allows `header()` to hold an
//! error back in a JP2 file that has not closed where this finds such a
//! suffix, and `tests/jp2_box_error_final.rs` checks it on the committed
//! inputs.
//!
//! This file has no dependency but `rust_j2k`, `held.rs` and
//! `inconsistent.rs`, which the including crate declares as sibling
//! modules, so the fuzz targets include all three with `#[path]`.

#![allow(dead_code)]

use super::held::{grown, main_header_end, same_error};
use super::inconsistent::checked;
use rust_j2k::{DecodeOptions, Error, Header, read_header_with};

fn u16_at(bytes: &[u8], at: usize) -> Option<usize> {
    let b = bytes.get(at..at.checked_add(2)?)?;
    Some(usize::from(u16::from_be_bytes([b[0], b[1]])))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<usize> {
    let b = bytes.get(at..at.checked_add(4)?)?;
    usize::try_from(u32::from_be_bytes([b[0], b[1], b[2], b[3]])).ok()
}

/// A `colr` box after the codestream too short for OpenJPEG's reader: a
/// fault the decode checks before the sRGB step and the tile-parts.
const SHORT_COLR: [u8; 10] = [0, 0, 0, 10, b'c', b'o', b'l', b'r', 1, 0];

/// The top-level types the decode checks after the codestream
/// (`src/jp2/after.rs`). Each is at fault holding one byte.
///
/// A copy of the crate's `jp2::after::CHECKED`, which is private, as is
/// the one in `held.rs`: a change there must be made in both, and a fault
/// the copies share with it is not seen here.
const CHECKED_AFTER: [&[u8; 4]; 8] = [
    b"jP  ", b"ftyp", b"jp2h", b"colr", b"bpcc", b"pclr", b"cmap", b"cdef",
];

/// Where the codestream starts in the JP2 file `bytes`: the payload of the
/// first top-level `jp2c` box, past the signature.
fn codestream_start(bytes: &[u8]) -> Option<usize> {
    let mut at = 12usize;
    loop {
        let lbox = u32_at(bytes, at)?;
        let kind = bytes.get(at + 4..at + 8)?;
        // OpenJPEG reads a `jp2c` box from its payload whatever its length,
        // once the input holds its header.
        if kind == b"jp2c" {
            return Some(at + if lbox == 1 { 16 } else { 8 }).filter(|&start| start <= bytes.len());
        }
        let (length, header) = match lbox {
            0 => (bytes.len() - at, 8),
            // An `XLBox` of 2^32 or more runs past any input, as in
            // `held::jp2c_payload`.
            1 => match (u32_at(bytes, at + 8)?, u32_at(bytes, at + 12)?) {
                (0, low) => (low, 16),
                _ => return None,
            },
            n => (n, 8),
        };
        if length < header {
            return None;
        }
        at = at.checked_add(length)?;
    }
}

/// The most zeros [`after_codestream`] pads a box with, and [`completed`]
/// a tile-part.
const MOST_PADDING: usize = 1 << 16;

/// A suffix after which the decode meets a box fault after the codestream.
///
/// A stand-in for a suffix too long to build is read on both sides of the
/// `header_split` oracle only where it is a real suffix or gives the errors
/// one gives ([`replaces_a_given_error`]): otherwise it can bring a fault of
/// its own, and a given error would fail on it though no suffix changes it.
enum Completion {
    /// The input with that suffix.
    Bytes(Vec<u8>),
    /// The suffix would take more than [`MOST_PADDING`] zeros, so it is not
    /// built: the box or tile-part the input ends inside is completed, then
    /// [`SHORT_COLR`] follows, as for [`Completion::Bytes`]. What it
    /// holds instead is the input with that box or tile-part dropped, then
    /// an `EOC` where it is a tile-part, then [`SHORT_COLR`]. The decode
    /// checks that box before the tile-parts, so an error read there too
    /// comes from before the bytes dropped, and no suffix replaces it.
    ///
    /// The box dropped follows an `EOC` that closed the codestream, and a
    /// tile-part dropped follows another, so the read up to the bytes
    /// dropped is that of the real suffix's input.
    Far(Vec<u8>),
    /// [`Completion::Far`] for the first tile-part. With it dropped, the
    /// main header runs into the `EOC`, a fault the real suffix never
    /// brings, so only a hold takes this input as evidence.
    FarFirstPart(Vec<u8>),
    /// The input ends inside a box of length 0 after the codestream, which
    /// OpenJPEG skips unread once 2^32 bytes or more follow its header
    /// ([`after_codestream`]). That suffix is not built: this holds the
    /// input up to that box, which [`replaceable`] reads under the sample
    /// limit of the longest such suffix ([`grown`]).
    Skipped(Vec<u8>),
    /// The input ends inside the type of a box after the codestream: one
    /// completion for each type it can still turn out to be.
    Each(Vec<Completion>),
}

impl Completion {
    /// Each input to read, and whether under the limit of the longest
    /// suffix ([`grown`]), leaving out a [`Completion::FarFirstPart`]
    /// unless `first_part`.
    fn inputs(self, first_part: bool, out: &mut Vec<(Vec<u8>, bool)>) {
        match self {
            Completion::Bytes(bytes) | Completion::Far(bytes) => out.push((bytes, false)),
            Completion::FarFirstPart(bytes) if first_part => out.push((bytes, false)),
            Completion::FarFirstPart(_) => {}
            Completion::Skipped(bytes) => out.push((bytes, true)),
            Completion::Each(each) => each.into_iter().for_each(|c| c.inputs(first_part, out)),
        }
    }
}

/// `prefix`, a JP2 file whose codestream ends at `at`, with the box after
/// it that the input ends inside made whole, with zeros or, where its
/// length is not in, the rest of [`SHORT_COLR`], then [`SHORT_COLR`]: a box
/// that OpenJPEG's walk after the codestream reads, at fault. A box of
/// length 0 runs to the end of the input, and OpenJPEG skips it unread once
/// 2^32 bytes or more follow its header, so its fault, whatever it is, is
/// one more bytes take away: that suffix is not built
/// ([`Completion::Skipped`]), and the input up to that box stands in for
/// it.
///
/// A box of `LBox` 1 has its length in its `XLBox`, and OpenJPEG's walk
/// reads on past it where that is under 2^32. Where the input ends inside
/// the `XLBox`, the zeros complete it ([`least_xlbox`]).
/// `None` where the walk reads no box past the input: it stopped at a
/// `jp2c`, an `XLBox` of 2^32 or more, or a box shorter than its header.
fn after_codestream(prefix: &[u8], mut at: usize) -> Option<Completion> {
    loop {
        let rest = prefix.get(at..)?;
        if rest.len() < 4 {
            return Some(Completion::Bytes(
                [prefix, &SHORT_COLR[rest.len()..]].concat(),
            ));
        }
        let length = u32_at(rest, 0)?;
        if rest.get(4..8) == Some(&b"jp2c"[..]) {
            return None;
        }
        if length == 0 && rest.len() >= 8 {
            return Some(Completion::Skipped(prefix[..at].to_vec()));
        }
        if rest.len() < 8 {
            // The input ends inside the box's type: complete it as each type
            // the decode checks that its bytes so far start, holding one
            // byte, which none of them takes, and also with zeros, as a
            // type it does not check.
            let kind = &rest[4..];
            let mut each: Vec<_> = CHECKED_AFTER
                .iter()
                .filter(|checked| checked.starts_with(kind))
                .map(|checked| Completion::Bytes([prefix, &checked[kind.len()..], &[1]].concat()))
                .collect();
            let zeros = [prefix, &[0; 4][kind.len()..]].concat();
            each.extend(after_codestream(&zeros, at));
            return Some(Completion::Each(each));
        }
        let (length, header) = match length {
            1 => (least_xlbox(rest)?, 16),
            n => (n, 8),
        };
        if length < header {
            return None;
        }
        if rest.len() < length {
            if length - rest.len() > MOST_PADDING {
                return Some(Completion::Far([&prefix[..at], &SHORT_COLR].concat()));
            }
            // Where the input ends inside an `XLBox`, the zeros complete it
            // as `length` too.
            let mut bytes = prefix.to_vec();
            bytes.resize(at + length, 0);
            bytes.extend(SHORT_COLR);
            return Some(Completion::Bytes(bytes));
        }
        at += length;
    }
}

/// The length of the box of `LBox` 1 at the start of `rest`, whose type the
/// input holds: its `XLBox`, or, where the input ends inside that field,
/// the least `XLBox` the bytes so far start, completed with zeros. `None`
/// where OpenJPEG's walk stops there whatever follows: a nonzero byte in
/// the high half makes it 2^32 or more (`held::walk_ends`).
///
/// A length under the 16 bytes of the header is a fault, at which the walk
/// stops too ([`after_codestream`] gives `None`). Where the field is cut,
/// that is the length of zeros, which [`changes`] tries as a suffix.
fn least_xlbox(rest: &[u8]) -> Option<usize> {
    let field = rest.get(8..rest.len().min(16)).unwrap_or_default();
    let mut be = [0u8; 8];
    be[..field.len()].copy_from_slice(field);
    let least = u64::from_be_bytes(be);
    if least >> 32 != 0 {
        return None;
    }
    usize::try_from(least).ok()
}

/// The fewest bytes of an `SOT` segment and the start of its tile-part:
/// `Lsot` 10, tile 0, and `Psot` 14, a tile-part with no data.
const MIN_SOT: [u8; 10] = [0xFF, 0x90, 0, 10, 0, 0, 0, 0, 0, 14];

/// `prefix`, a JP2 file cut inside or just after its codestream's
/// tile-parts, with zeros to the end of the tile-part the input ends
/// inside, an `EOC`, then [`SHORT_COLR`]: an input on which the decode
/// meets a box fault before the sRGB step and every tile. Where the input
/// ends inside a marker or an `SOT` before the end of its `Psot`, the rest
/// of [`MIN_SOT`] completes it; where it holds the `EOC`, the boxes after
/// it are completed instead ([`after_codestream`]). The tile-part is not
/// padded where it takes more than [`MOST_PADDING`] zeros
/// ([`Completion::Far`]).
fn completed(prefix: &[u8]) -> Option<Completion> {
    let start = codestream_start(prefix)?;
    let codestream = &prefix[start..];
    if !codestream.starts_with(&[0xFF, 0x4F]) {
        return None;
    }
    let mut at = main_header_end(codestream)?;
    // Whether the zeros up to `end`, the end of the tile-part the input
    // ends inside, are over [`MOST_PADDING`].
    let far = |end: usize| end.saturating_sub(codestream.len()) > MOST_PADDING;
    // The input up to the tile-part at `part`, then an `EOC` and
    // [`SHORT_COLR`].
    let first = at;
    let dropped = |part: usize| {
        let bytes = [&prefix[..start + part], &[0xFF, 0xD9], &SHORT_COLR].concat();
        if part == first {
            Completion::FarFirstPart(bytes)
        } else {
            Completion::Far(bytes)
        }
    };
    // Where the last tile-part walked starts.
    let mut part = at;
    let end = loop {
        let rest = codestream.get(at..).unwrap_or_default();
        if rest.is_empty() {
            break at;
        }
        if rest.starts_with(&[0xFF, 0xD9]) {
            return after_codestream(prefix, start + at + 2);
        }
        let cut = rest.len().min(MIN_SOT.len());
        let sot = [&rest[..cut], &MIN_SOT[cut..]].concat();
        if u16_at(&sot, 0)? != 0xFF90 {
            return None;
        }
        let psot = u32_at(&sot, 6)?;
        if psot < 14 {
            return None;
        }
        if cut < MIN_SOT.len() {
            let end = at.checked_add(psot)?;
            if far(end) {
                return Some(dropped(at));
            }
            let mut bytes = [prefix, &sot[cut..]].concat();
            bytes.resize(start + end, 0);
            bytes.extend([0xFF, 0xD9]);
            bytes.extend(SHORT_COLR);
            return Some(Completion::Bytes(bytes));
        }
        part = at;
        at = at.checked_add(psot)?;
    };
    if far(end) {
        return Some(dropped(part));
    }
    let mut bytes = prefix.to_vec();
    bytes.resize(start + end, 0);
    bytes.extend([0xFF, 0xD9]);
    bytes.extend(SHORT_COLR);
    Some(Completion::Bytes(bytes))
}

/// Whether more bytes can change what `read_header_with` gives on the JP2
/// prefix `prefix`: some suffix tried here gives another answer. A fault of
/// a box held whole, and of the boxes before it, passes none. Where the
/// suffix is too long to build ([`Completion::Far`],
/// [`Completion::Skipped`]), the input it holds stands in for it, the
/// latter under the sample limit of the longest such suffix ([`grown`]).
pub fn replaceable(prefix: &[u8], options: &DecodeOptions) -> bool {
    changes(prefix, options, true)
}

/// [`replaceable`] for an error `header` gives: every suffix it tries but
/// the stand-in that drops the first tile-part
/// ([`Completion::FarFirstPart`]). Each input read here is a real suffix's,
/// or gives the errors one gives ([`Completion`]), so where it changes the
/// answer, a real suffix does too. An oracle that allows a hold may take
/// the stand-in left out as evidence; one that refuses a given error may
/// not, as with that tile-part dropped the read meets an `EOC` before any
/// tile-part, which the suffix it stands in for never brings.
pub fn replaces_a_given_error(prefix: &[u8], options: &DecodeOptions) -> bool {
    changes(prefix, options, false)
}

/// [`replaceable`], with the input of [`Completion::FarFirstPart`] tried
/// where `first_part`.
fn changes(prefix: &[u8], options: &DecodeOptions, first_part: bool) -> bool {
    let lenient = options.clone().with_strict(false);
    let answer = |bytes: &[u8], options: &DecodeOptions| checked(read_header_with(bytes, options));
    // Another answer: not the same error but for what a refusal of a limit
    // says of the cap ([`same_error`]), which a larger limit, or more bytes
    // under the default one, change without lifting it.
    let differs = |now: &Result<Header, Error>, base: &Result<Header, Error>| match (now, base) {
        (Err(now), Err(base)) => !same_error(now, base),
        _ => format!("{now:?}") != format!("{base:?}"),
    };
    let base = answer(prefix, &lenient);
    let mut longer = vec![
        ([prefix, &[0; 64][..]].concat(), lenient.clone()),
        ([prefix, &vec![0; 8192][..]].concat(), lenient.clone()),
        ([prefix, &SHORT_COLR[..]].concat(), lenient.clone()),
    ];
    let mut inputs = Vec::new();
    if let Some(completion) = completed(prefix) {
        completion.inputs(first_part, &mut inputs);
    }
    for (bytes, skipped) in inputs {
        let options = if skipped {
            grown(&lenient)
        } else {
            lenient.clone()
        };
        longer.push((bytes, options));
    }
    longer
        .iter()
        .any(|(bytes, options)| differs(&answer(bytes, options), &base))
}
