//! The Colour Specification box (I.5.3.3) and the Bits Per Component box
//! (I.5.3.2).
//!
//! Both are read the way OpenJPEG 2.5.0 reads them (`opj_jp2_read_colr`,
//! `opj_jp2_read_bpcc`), on accept and reject as well as on value, for the
//! boxes before the codestream. OpenJPEG reads the header boxes again after
//! `jp2c` and can reject these shapes there; so does this decoder (see
//! [`super::after`]):
//!
//! - Every `colr` before the codestream must hold at least 3 bytes, including
//!   the ones that are ignored, because the size check runs before the "already have a `colr`"
//!   check.
//! - The first `colr` with `METH` 1 or 2 is the one that counts. A box with
//!   any other `METH` is ignored whole and does not count as the first.
//! - `METH` 1 needs 7 bytes (`EnumCS` is 4); extra bytes are ignored.
//!   `METH` 2 keeps everything after the 3 header bytes as the profile, and an
//!   empty profile is refused.
//! - Every `bpcc` before the codestream must hold exactly `NC` bytes, whatever `ihdr.BPC` says; a
//!   `bpcc` that comes before `ihdr` sees `NC` as 0. The depths themselves are
//!   not used: SIZ is the truth for depth and sign.

use super::header::Jp2Header;
use super::metadata::ColorSpace;
use crate::{Error, Result};

/// `METH` for an enumerated color space.
const ENUMERATED: u8 = 1;
/// `METH` for a restricted ICC profile.
const RESTRICTED_ICC: u8 = 2;

/// Check every `bpcc` against the component count. OpenJPEG checks a `bpcc`
/// as it reads it, against the `NC` of the `ihdr` read so far, which is still
/// 0 for a `bpcc` that comes before `ihdr`: such a box must be empty.
pub(crate) fn check_bpcc(header: &Jp2Header<'_>) -> Result<()> {
    for (at, child) in header.children().enumerate() {
        if &child.kind != b"bpcc" {
            continue;
        }
        let before_ihdr = at < header.ihdr_at;
        let components = if before_ihdr {
            0
        } else {
            usize::from(header.ihdr.components)
        };
        if child.payload.len() != components {
            return Err(Error::file_format(format!(
                "a `bpcc` box holds {} bytes; it needs one per component ({components}{})",
                child.payload.len(),
                if before_ihdr {
                    ", as `ihdr` has not been read yet"
                } else {
                    ""
                }
            )));
        }
    }
    Ok(())
}

/// The color space a file declares, as [`read`] finds it: a
/// [`ColorSpace`] other than [`ColorSpace::RestrictedIcc`], or the ICC
/// profile, as the bytes of the input, which the metadata copies once
/// (see [`super::Copier`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Declared<'a> {
    Space(ColorSpace),
    Icc(&'a [u8]),
}

impl Declared<'_> {
    /// The color space, with the profile copied.
    #[cfg(test)]
    pub(crate) fn space(&self) -> ColorSpace {
        match self {
            Declared::Space(space) => space.clone(),
            Declared::Icc(profile) => {
                ColorSpace::RestrictedIcc(super::metadata::Payload::copy_of(profile))
            }
        }
    }
}

/// The color space the file declares: the first usable `colr`, or
/// [`ColorSpace::Unknown`] if there is none. `ihdr.UnkC` is not consulted, as
/// in OpenJPEG: Kakadu writes `UnkC` 1 beside a `colr` it means (I.5.3.1 says
/// to treat the image as if the methods reproduce it accurately). Every `colr`
/// is still held to its size rules, so a malformed box is refused even when it
/// would not have been used. The header reads each `colr` as the walk meets
/// it ([`ColrScan`]), so this needs no record of them.
pub(crate) fn read<'a>(header: &Jp2Header<'a>) -> Result<Declared<'a>> {
    header
        .color()
        .found
        .clone()
        .map(|first| first.unwrap_or(Declared::Space(ColorSpace::Unknown)))
}

/// What [`read`] and the walk after the codestream need of the `colr` boxes
/// before it, read one box at a time in read order as the walk meets them:
/// the first usable box or the first fault, whether any box has `METH` 1 or
/// 2, and how many there are. It holds no record of the boxes, so it is the
/// same whether the walk records them or the walks hold their list.
#[derive(Debug, Clone)]
pub(crate) struct ColrScan<'a> {
    /// The first usable `colr`, or the first fault, in read order:
    /// `Ok(None)` while neither has been met. A `colr` under 3 bytes is a
    /// fault wherever it is; a `METH` 1 or 2 box that cannot be read is one
    /// only where no usable box comes before it.
    found: Result<Option<Declared<'a>>>,
    /// Whether a `colr` with `METH` 1 or 2 has been read, usable or not.
    any_method: bool,
    /// How many `colr` boxes have been read.
    count: usize,
}

impl Default for ColrScan<'_> {
    fn default() -> Self {
        ColrScan {
            found: Ok(None),
            any_method: false,
            count: 0,
        }
    }
}

impl<'a> ColrScan<'a> {
    /// Read the next `colr` in read order, as [`read`] once read the boxes
    /// in turn: the first fault ends the reading.
    pub(crate) fn see(&mut self, payload: &'a [u8]) {
        self.count += 1;
        self.any_method |= matches!(payload.first(), Some(&(ENUMERATED | RESTRICTED_ICC)));
        let Ok(first) = &self.found else {
            return;
        };
        if payload.len() < 3 {
            self.found = Err(Error::file_format(format!(
                "a `colr` box holds {} bytes; it needs at least 3 (`METH`, `PREC`, `APPROX`)",
                payload.len()
            )));
        } else if first.is_none() {
            self.found = parse_usable(payload);
        }
    }

    /// Whether a `colr` with `METH` 1 or 2 has been read. Where [`read`]
    /// passes, the first such box is the usable one it found.
    pub(crate) fn any_method(&self) -> bool {
        self.any_method
    }

    /// How many `colr` boxes have been read.
    pub(crate) fn count(&self) -> usize {
        self.count
    }
}

/// A [`ColrScan`] that passed, apart from the input: the color space it
/// found, with where an ICC profile sits in the input. The walks keep it with
/// the rest of what the walk before the codestream read ([`super::Walked`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeptScan {
    found: Option<KeptDeclared>,
    any_method: bool,
    count: usize,
}

/// A [`Declared`] apart from the input.
#[derive(Debug, Clone, PartialEq, Eq)]
enum KeptDeclared {
    Space(ColorSpace),
    /// Where the profile starts and ends in the input.
    Icc(usize, usize),
}

impl<'a> ColrScan<'a> {
    /// This scan apart from `input`, the input it read; `None` where it found
    /// a fault, which the walks keep apart.
    pub(crate) fn kept(&self, input: &[u8]) -> Option<KeptScan> {
        let found = match self.found.as_ref().ok()? {
            None => None,
            Some(Declared::Space(space)) => Some(KeptDeclared::Space(space.clone())),
            Some(Declared::Icc(profile)) => {
                let start = profile.as_ptr().addr().wrapping_sub(input.as_ptr().addr());
                Some(KeptDeclared::Icc(
                    start,
                    start.saturating_add(profile.len()),
                ))
            }
        };
        Some(KeptScan {
            found,
            any_method: self.any_method,
            count: self.count,
        })
    }

    /// The scan `kept` holds, of `input`, a no shorter input than the one
    /// it read. `None` where a profile is past the end of `input`.
    pub(crate) fn of_kept(kept: &KeptScan, input: &'a [u8]) -> Option<Self> {
        let found = match &kept.found {
            None => None,
            Some(KeptDeclared::Space(space)) => Some(Declared::Space(space.clone())),
            Some(KeptDeclared::Icc(start, end)) => Some(Declared::Icc(input.get(*start..*end)?)),
        };
        Some(ColrScan {
            found: Ok(found),
            any_method: kept.any_method,
            count: kept.count,
        })
    }
}

/// Read one `colr` of at least 3 bytes. `None` for a `METH` that is neither 1
/// nor 2: the box is ignored and does not count as the first.
pub(super) fn parse_usable(payload: &[u8]) -> Result<Option<Declared<'_>>> {
    if !is_usable(payload)? {
        return Ok(None);
    }
    let rest = &payload[3..];
    if payload[0] == ENUMERATED {
        // `is_usable` has refused a shorter `rest`; the pattern is what binds
        // the four bytes.
        let &[a, b, c, d, ..] = rest else {
            return Err(short_enumerated(payload.len()));
        };
        return Ok(Some(Declared::Space(
            match u32::from_be_bytes([a, b, c, d]) {
                16 => ColorSpace::Srgb,
                17 => ColorSpace::Grayscale,
                18 => ColorSpace::Sycc,
                other => ColorSpace::Enumerated(other),
            },
        )));
    }
    Ok(Some(Declared::Icc(rest)))
}

/// Whether [`parse_usable`] takes a `colr` of at least 3 bytes as usable,
/// with the same errors, without copying its profile. Reads the method, the
/// length of an enumerated color space, and whether a profile is empty,
/// nothing more: [`super::after::passes_on`] depends on that. A payload
/// under 3 bytes, which the callers refuse first, is not usable.
pub(super) fn is_usable(payload: &[u8]) -> Result<bool> {
    let (Some(&method), Some(rest)) = (payload.first(), payload.get(3..)) else {
        return Ok(false);
    };
    match method {
        ENUMERATED if rest.len() < 4 => Err(short_enumerated(payload.len())),
        RESTRICTED_ICC if rest.is_empty() => Err(Error::file_format(
            "a `colr` box with `METH` 2 holds no ICC profile",
        )),
        ENUMERATED | RESTRICTED_ICC => Ok(true),
        _ => Ok(false),
    }
}

fn short_enumerated(length: usize) -> Error {
    Error::file_format(format!(
        "a `colr` box with `METH` 1 holds {length} bytes; it needs 7 for the \
         enumerated color space",
    ))
}
