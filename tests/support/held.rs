//! Whether more bytes can change an error an incremental decoder holds.
//!
//! The rule the decoder follows, in every file shape: it holds an error
//! while more bytes can bring another, and gives it once none can. Two
//! kinds of byte can.
//!
//! - **Bytes of the file.** The one-shot decode parses every tile-part
//!   before it decodes a tile, so an error met after that parse gives way to
//!   a fault in a later tile-part. `refine` waits on such an error
//!   (`Waiting::Held`) and `header` gives the header, until the input
//!   closes ([`closes`]): a codestream whose chain of `SOT`s steps by
//!   nonzero `Psot`s to an `EOC` the input holds, and in a JP2 file no box
//!   after it that the decode checks first can still be read.
//! - **Any bytes at all.** The default sample limit grows with the input,
//!   so bytes past the end of the codestream raise the caps the header read
//!   counts tiles under. Where `header` meets an error only because a tile
//!   is over a cap, or the count stopped at its budget, it holds that error
//!   while the limit can still grow, and gives it only where the count
//!   under the largest limit more bytes bring ([`grown`]) meets the same
//!   error. This holds in a raw codestream closed by its `EOC` as much as in
//!   a JP2 file: [`lifted_by_bytes`] finds it from the one-shot call.
//!
//! In a JP2 file this file finds the first kind from the bytes, as OpenJPEG
//! 2.5.0 reads them, and not through the decoder: OpenJPEG decodes the
//! codestream from the start of the first `jp2c` box's payload, whatever
//! that box's length, and then walks the boxes from just after the `EOC`.
//! That walk ends for good at a `jp2c` box, or at an `XLBox` of 2^32 or
//! more. Anything else it can still read more of: fewer than 8 bytes, a box
//! the input ends inside, or a box of length 0, which runs to the end of
//! the file.
//!
//! The decoder also takes a JP2 file's codestream as closed in shapes this
//! file does not: where the tile-part chain is broken on bytes in and the
//! `jp2c` box's length ends the box within the input, as it then reads the
//! same codestream whatever follows; after a box of length 0 of a type the
//! decode never checks there (an `xml `, say), as no box can follow it and
//! its contents are never at fault; and after a `colr` of length 0 there
//! that the decode passes, as it passes with any bytes more. So the oracles
//! allow a hold there that the decoder does not make, and the
//! `header_split` oracle (`header_oracle.rs`) checks from the other side
//! that an error given is one no suffix changes.
//!
//! This file has no dependency but `rust_j2k`. It does not say which errors
//! are held: an oracle allows a held error only where more bytes can change
//! it, and checks it against the error the one-shot call gives.

#![allow(dead_code)]

use rust_j2k::{DecodeOptions, Error, SampleLimit, read_header_with};

/// `options` with the sample limit of the longest input: the largest limit
/// more bytes can bring, [`SampleLimit::Unlimited`], unless the limit is a
/// ceiling the caller set ([`SampleLimit::AtMost`]), which no byte raises.
///
/// The default limit grows with the input: it is the larger of 2^29 and 8
/// samples a byte (`samples::default_limit`). A `Raised` factor multiplies
/// it, and both stop at the samples the target can address, which is what
/// `Unlimited` allows: 2^32 more bytes raise the default to about 2^35, and
/// it reaches that stop only past about 2^58 bytes. Bytes past the end of a
/// codestream closed by its `EOC`, or past a box of length 0 after it that
/// OpenJPEG skips unread once 2^32 bytes or more follow its header, change
/// nothing the read reads: so the longest suffix, under the largest limit,
/// stands in for them all. A larger limit refuses fewer tiles, so where the
/// header read meets a tile-part fault only because a tile is over a cap,
/// it does not meet it there, as on that longer input (the decode, which
/// parses every tile-part, still refuses it). A fault that needs no cap to
/// be met stays, and so does a tile past what the target can address.
pub fn grown(options: &DecodeOptions) -> DecodeOptions {
    match options.sample_limit() {
        SampleLimit::AtMost(_) => options.clone(),
        _ => options.clone().with_sample_limit(SampleLimit::Unlimited),
    }
}

/// Whether `a` and `b` are the same error, but for what a refusal of a
/// limit says of the cap: the same `Debug` text, or a refusal of a limit
/// of the same kind for the same tile.
///
/// A copy of the crate's `pipeline::hold::same_stop`, which is private and
/// decides when `header` gives a stop: a fault the two share is not seen
/// by an oracle that uses this.
pub fn same_error(a: &Error, b: &Error) -> bool {
    match (a, b) {
        (Error::Limit(a), Error::Limit(b)) => {
            a.kind() == b.kind()
                && a.refused_at().map(|at| at.tile()) == b.refused_at().map(|at| at.tile())
        }
        _ => format!("{a:?}") == format!("{b:?}"),
    }
}

/// Whether bytes alone, by raising the sample limit, can take away or
/// change the error `read_header_with` gives on `prefix` under `options`
/// with `strict` off: the read under [`grown`] gives another answer.
/// `false` where it gives no error, or the main header is cut short.
pub fn lifted_by_bytes(prefix: &[u8], options: &DecodeOptions) -> bool {
    let lenient = options.clone().with_strict(false);
    match read_header_with(prefix, &lenient) {
        Err(Error::Incomplete(_)) | Ok(_) => false,
        Err(now) => !matches!(
            read_header_with(prefix, &grown(&lenient)),
            Err(longer) if same_error(&now, &longer)
        ),
    }
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        bytes.get(at..at.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        bytes.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

/// The JP2 signature box, which a JP2 file starts with.
const JP2_SIGNATURE: [u8; 12] = [0, 0, 0, 12, b'j', b'P', b' ', b' ', 0x0D, 0x0A, 0x87, 0x0A];

/// Whether `bytes` close: a codestream (it starts with `SOC`) whose chain of
/// `SOT`s, from the first, steps by nonzero `Psot`s to an `EOC` the input
/// holds, or a JP2 file whose codestream closes so and after which no box
/// can be read ([`jp2_closes`]). Anything else does not.
pub fn closes(bytes: &[u8]) -> bool {
    if bytes.starts_with(&[0xFF, 0x4F]) {
        return codestream_end(bytes).is_some();
    }
    jp2_closes(bytes)
}

/// Where the main header of `codestream`, which starts with `SOC`, ends: the
/// offset of its first `SOT`. `None` where the input ends before that, or a
/// marker no main header holds comes first. Each marker has a length and a
/// segment, but those ISO/IEC 15444-1 gives none (A.1.3): the reserved
/// `0xFF30` to `0xFF3F` and `EPH`, two bytes each. `SOC`, `SOD` and `EOC`
/// have none either, and no main header holds them.
pub fn main_header_end(codestream: &[u8]) -> Option<usize> {
    let mut at = 2usize;
    loop {
        match u16_at(codestream, at)? {
            0xFF90 => return Some(at),
            0xFF4F | 0xFF93 | 0xFFD9 => return None,
            0xFF30..=0xFF3F | 0xFF92 => at += 2,
            _ => at += 2 + usize::from(u16_at(codestream, at + 2)?),
        }
    }
}

/// Where the codestream at the start of `bytes` closes, just past its
/// `EOC`: its chain of `SOT`s, from the first, steps by nonzero `Psot`s to
/// an `EOC` the input holds.
fn codestream_end(bytes: &[u8]) -> Option<usize> {
    if !bytes.starts_with(&[0xFF, 0x4F]) {
        return None;
    }
    let mut at = main_header_end(bytes)?;
    loop {
        if u16_at(bytes, at) != Some(0xFF90) {
            return None;
        }
        match u32_at(bytes, at + 6)? {
            0 => return None,
            psot => at = at.saturating_add(psot as usize),
        }
        match u16_at(bytes, at)? {
            0xFFD9 => return Some(at + 2),
            0xFF90 => {}
            _ => return None,
        }
    }
}

/// Whether the JP2 file `bytes` closes: its codestream, from the payload of
/// its first top-level `jp2c` box, closes ([`codestream_end`]), and the
/// walk of the boxes after it stops for good on bytes the input holds.
fn jp2_closes(bytes: &[u8]) -> bool {
    if !bytes.starts_with(&JP2_SIGNATURE) {
        return false;
    }
    let Some(start) = jp2c_payload(bytes) else {
        return false;
    };
    let Some(end) = codestream_end(&bytes[start..]) else {
        return false;
    };
    walk_ends(&bytes[start + end..])
}

/// The top-level types the decode checks after the codestream
/// (`src/jp2/after.rs`); it takes every other type whatever it holds.
///
/// A copy of the crate's `jp2::after::CHECKED`, which is private, as is
/// the one in `replaceable.rs`: a change there must be made in both, and a
/// fault the copies share with it is not seen here.
const CHECKED_AFTER: [&[u8; 4]; 8] = [
    b"jP  ", b"ftyp", b"jp2h", b"colr", b"bpcc", b"pclr", b"cmap", b"cdef",
];

/// Whether, in the JP2 file `bytes`, no byte appended can bring a fault of
/// a box after the codestream that the decode meets before a refusal of
/// the sRGB step, where none is met now: its codestream closes
/// ([`codestream_end`]), and OpenJPEG's walk of the whole boxes after it
/// stops for good, at a `jp2c` or an `XLBox` of 2^32 or more, or ends on a
/// box of length 0 that is a `colr` (which, passing now, passes whatever
/// follows) or of a type the decode does not check, or on the header of a
/// box of length 0 cut inside a type that starts none it checks. Anything
/// else, a box of length 0 cut before its type included, is `false`.
pub fn after_settles(bytes: &[u8]) -> bool {
    walk_after_settles(bytes, true)
}

/// [`after_settles`], but `false` where the walk ends on a `colr` of length
/// 0, which can still be read on (`jp2::AfterBoxes::Passing`). Where this
/// is true, the decode takes the walk after the codestream as final
/// (`jp2::AfterBoxes::Final`), and gives a size-limit refusal more bytes
/// lift.
pub fn after_final(bytes: &[u8]) -> bool {
    walk_after_settles(bytes, false)
}

/// Whether `bytes` start as a JP2 file, with its signature box.
pub fn is_jp2(bytes: &[u8]) -> bool {
    bytes.starts_with(&JP2_SIGNATURE)
}

/// Whether the codestream of the JP2 file `bytes`, from the payload of its
/// first top-level `jp2c` box, closes ([`codestream_end`]).
pub fn jp2_codestream_closes(bytes: &[u8]) -> bool {
    bytes.starts_with(&JP2_SIGNATURE)
        && jp2c_payload(bytes).is_some_and(|start| codestream_end(&bytes[start..]).is_some())
}

/// [`after_settles`], or, where not `colr_passes`, [`after_final`].
fn walk_after_settles(bytes: &[u8], colr_passes: bool) -> bool {
    if !bytes.starts_with(&JP2_SIGNATURE) {
        return false;
    }
    let Some(start) = jp2c_payload(bytes) else {
        return false;
    };
    let Some(end) = codestream_end(&bytes[start..]) else {
        return false;
    };
    let mut rest = &bytes[start + end..];
    loop {
        let Some(lbox) = u32_at(rest, 0) else {
            return false;
        };
        let kind = &rest[4..rest.len().min(8)];
        if lbox == 0 {
            return match <&[u8; 4]>::try_from(kind) {
                Ok(kind) => (colr_passes && kind == b"colr") || !CHECKED_AFTER.contains(&kind),
                Err(_) => !kind.is_empty() && !CHECKED_AFTER.iter().any(|c| c.starts_with(kind)),
            };
        }
        if kind.len() < 4 {
            return false;
        }
        if kind == b"jp2c" {
            return true;
        }
        let (length, header) = if lbox == 1 {
            let Some(high) = u32_at(rest, 8) else {
                return false;
            };
            if high != 0 {
                return true;
            }
            match u32_at(rest, 12) {
                Some(low) => (low as usize, 16),
                None => return false,
            }
        } else {
            (lbox as usize, 8)
        };
        if length < header {
            return false;
        }
        match rest.get(length..) {
            Some(after) => rest = after,
            None => return false,
        }
    }
}

/// Where the payload of the first top-level `jp2c` box of `bytes` starts,
/// if the input holds every box before it and that box's header.
fn jp2c_payload(bytes: &[u8]) -> Option<usize> {
    let mut at = 0usize;
    loop {
        let lbox = u32_at(bytes, at)?;
        // OpenJPEG reads a `jp2c` box from its payload whatever its length,
        // 0 (to the end of the file) included.
        if bytes.get(at + 4..at + 8)? == b"jp2c" {
            let header = if lbox == 1 { 16 } else { 8 };
            return Some(at + header).filter(|&start| start <= bytes.len());
        }
        let (length, header) = match lbox {
            // A box of length 0 runs to the end of the file: nothing follows.
            0 => return None,
            1 => match (u32_at(bytes, at + 8)?, u32_at(bytes, at + 12)?) {
                (0, low) => (low as usize, 16),
                _ => return None,
            },
            n => (n as usize, 8),
        };
        if length < header {
            return None;
        }
        at = at.checked_add(length)?;
    }
}

/// Whether OpenJPEG's walk of the boxes in `rest`, the bytes after the
/// codestream, stops for good, whatever bytes follow: at a `jp2c` box's
/// header, or at an `XLBox` whose high half holds a nonzero byte. It stops
/// too at a box shorter than its own header, a fault, but then more
/// bytes cannot change it, and the decode gives that fault before the
/// tile-parts' errors; that is left as not closed.
fn walk_ends(mut rest: &[u8]) -> bool {
    loop {
        let Some(lbox) = u32_at(rest, 0) else {
            return false;
        };
        let Some(kind) = rest.get(4..8) else {
            return false;
        };
        if kind == b"jp2c" {
            return true;
        }
        let (length, header) = match lbox {
            0 => return false,
            1 => {
                let high = rest.get(8..rest.len().min(12)).unwrap_or_default();
                if high.iter().any(|&b| b != 0) {
                    return true;
                }
                match u32_at(rest, 12) {
                    Some(low) => (low as usize, 16),
                    None => return false,
                }
            }
            n => (n as usize, 8),
        };
        if length < header {
            return false;
        }
        match rest.get(length..) {
            Some(after) => rest = after,
            None => return false,
        }
    }
}
