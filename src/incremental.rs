//! A decoder fed a file as it arrives, which gives a refined image as
//! more of it comes in (see [`IncrementalDecoder`]).

use std::fmt;
use std::sync::{Mutex, PoisonError, TryLockError};

use crate::pipeline::checks::check_options;
use crate::pipeline::decode::decode_metered;
use crate::pipeline::header::{HeaderCache, read_header_streamed};
use crate::pipeline::meter::{Ledger, Refusal, Spent, lifts_with_bytes};
use crate::{DecodeOptions, Error, Header, Image, LimitDetail, Region, Result, decode_with, jp2};
#[cfg(doc)]
use crate::{LimitKind, Raise};

/// A decoder for a file that arrives a piece at a time, from a network or a
/// slow disk.
///
/// [`feed`](Self::feed) appends bytes as they come in, and
/// [`refine`](Self::refine) decodes what has come in so far. Each image
/// `refine` returns is the image [`decode_with`] gives with
/// [`strict`](DecodeOptions::strict) off on the bytes fed so far, with its
/// [`report`](Image::report) saying what those bytes do not hold yet: the
/// quality layers and resolutions that are complete, and the tiles still
/// missing. [`bytes_decoded`](Self::bytes_decoded) is how many bytes that
/// image is the decode of. Once the input ends, [`finish`](Self::finish)
/// decodes all of it under the decoder's options.
///
/// `refine` does not have to decode every time it is called, so a caller
/// can call it after every read, however small. It decodes at least each
/// time the bytes fed have doubled since it last decoded or tried to, and
/// may decode more often; when it does not decode, it returns
/// [`Waiting::MoreBytes`]. The first refine called with at least one byte
/// fed tries; one called with none fed waits and is not a try. A try that
/// a work bound refuses counts, so the next refine waits for twice its
/// bytes.
///
/// The decoder keeps each tile's packet walk (what it has read of the
/// tile's packet headers so far) between refines, so a refine reads only
/// the packets that have come in since the last one. Over all
/// the refines, the packet headers are read about once, as one decode reads
/// them; a packet the data cuts is read again by each refine ([the packets
/// a refine reads
/// again](https://github.com/D0ubleD0uble/rust-j2k/blob/main/docs/incremental-decoding.md)).
/// Each refine is held to the packet bound of a decode of its bytes on its
/// own: it is charged the packet visits that decode would spend, and a
/// refine that decode is refused for returns [`Waiting::WorkLimit`].
///
/// The code-block work is done again by each refine that decodes, so the
/// code-block work every `refine` has spent is held to the bound one decode
/// of the bytes fed has, raised as the options say. A refine the rest of
/// that bound cannot cover returns [`Waiting::WorkLimit`] where its own
/// work passes the whole bound at the tile it is refused at, and
/// [`Waiting::BoundSpent`] where what the earlier refines spent put it past
/// at an earlier tile, whether or not the whole bound refuses a later one.
/// So a file whose code-blocks cost a lot may give no image before
/// `finish`, which is a decode of its own, under its own bound. Each refine that returns an
/// image also builds the whole image, as one decode does: it allocates the
/// samples and runs the inverse wavelet and color transforms over them,
/// outside the work bounds. Under the doubling cadence a file of `n` bytes
/// gives at most about `log2(n)` images, so a large image fed in small
/// pieces costs up to that many reconstructions.
///
/// Between calls the decoder keeps the bytes fed and the tiles' packet
/// walks. The walks kept hold at most twice the image's samples plus twice
/// the walk of the largest tile walked so far. They also hold at most the
/// larger of 1 MiB and 32 bytes per byte fed, so a short file that declares a
/// large image holds little between calls: a file of 1228 bytes that declares a
/// 16384 x 16384 image holds no walk. A tile whose walk would pass either bound
/// is walked from the start by each refine instead, until more bytes make room
/// for it. Those walks, and a walk started again when a later tile-part changes
/// a tile's order of packets, spend at most five times the packet bound of one
/// decode of the bytes fed over all the refines together: once they pass four,
/// a refine that would walk such a tile again returns [`Waiting::RepeatLimit`],
/// and `finish` decodes the file. On top of these bounds the decoder keeps a
/// table of 24 bytes for each tile index up to the highest it has seen, which
/// comes to about 1.5 MiB for the 65535 tiles a file can have (up to twice that
/// in capacity as the table grows). What [`header`](Self::header) keeps between
/// its calls comes to about 140 bytes for each tile counted under its own
/// header and up to 9 bytes for each other tile, plus the parse of the main
/// header once it is whole (16 bytes for each `PPM` segment and none of the
/// `PPM` data; 8.7 MB at most), and while the main header is cut short, what
/// its segments read so far set (about 13 MB at most).
/// Each refine also holds what [`decode_with`] holds for the
/// same bytes, so the decoder holds at most one decode's peak plus the walks
/// kept (twice the image's samples plus twice the walk of the largest tile
/// walked so far; a change of the region or the reduction keeps that walk),
/// plus up to twice the bytes fed, as their `Vec` may hold twice their length
/// in capacity. After the options change, these bounds hold from the first
/// refine that decodes under the new options. A refine refused before that,
/// partway through the tiles, can leave the walks of later tiles above the new
/// room, but not above the larger of 1 MiB and 32 bytes per byte fed.
///
/// The reduction, the layer cap and the region can change between refines,
/// with [`set_resolution_reduction`](Self::set_resolution_reduction),
/// [`set_max_quality_layers`](Self::set_max_quality_layers) and
/// [`set_region`](Self::set_region), for a viewer that zooms or pans while
/// the file arrives. Each later image is then the strict-off decode of its
/// bytes under the new options. A change of region keeps the packet walks,
/// unless the walks kept are past the room of the new region's decode: then
/// the next refine that decodes lets go of the walks of tiles the region
/// does not read until the rest fit (see [`set_region`](Self::set_region)).
/// A change of the reduction keeps them too. A larger reduction has a
/// smaller image, so the walks kept may no longer fit: the next refine lets
/// go of the walks it reads that no longer fit, and walks those tiles from
/// the start until there is room. A change of the
/// layer cap lets them go, and the walks built again are charged to the
/// same bound as the walks of tiles not kept, so changing the options back
/// and forth does not buy free walks.
/// [`header`](Self::header) reads the header of the bytes fed so far, and
/// [`bytes`](Self::bytes) borrows them.
///
/// ```
/// use rust_j2k::{DecodeOptions, IncrementalDecoder, Refined};
///
/// # let file = include_bytes!(concat!(
/// #     env!("CARGO_MANIFEST_DIR"),
/// #     "/tests/fixtures/layers/lrcp.j2k"
/// # )).to_vec();
/// # /*
/// let file = std::fs::read("image.j2k")?;
/// # */
/// let mut decoder = IncrementalDecoder::new(DecodeOptions::default())?;
/// // The file arrives 500 bytes at a time.
/// for piece in file.chunks(500) {
///     decoder.feed(piece);
///     if let Refined::Image(image) = decoder.refine()? {
///         // Show the image of what has arrived so far. Its report says
///         // what is still missing.
///         println!(
///             "{} bytes: {}x{}, complete: {}",
///             decoder.bytes_decoded(),
///             image.width,
///             image.height,
///             image.report.is_complete()
///         );
///     }
/// }
/// // The input has ended: decode all of it, under the decoder's options
/// // (strict here).
/// let image = decoder.finish()?;
/// assert!(image.report.is_complete());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// An error from `refine` is the error [`decode_with`] gives with `strict` off
/// on the same bytes, and the one it gives on any longer input: a fault in
/// the boxes, the main header or the tile-parts, such as a marker segment
/// with an invalid field, or an [`Error::Limit`] that does not depend on how
/// many bytes there are, such as an image too large for the target to
/// address, too many `POC` volumes, or a refusal of the image by a sample
/// limit of [`SampleLimit::AtMost`](crate::SampleLimit::AtMost). More bytes
/// do not undo these, so once `refine` returns an error, every later
/// `refine` returns the same error without decoding, until a change of
/// options. Some refusals are not final
/// while bytes may still come, so `refine` waits on them, with the reason as a
/// [`Waiting`], and only `finish` reports them: a main header cut short
/// ([`Error::Incomplete`], or, on 1 to 4 bytes that start no JPEG 2000
/// file, the not-JPEG-2000 [`Error::Codestream`] that `decode_with` gives
/// on them), a refusal by the default or a
/// [`Raised`](crate::SampleLimit::Raised) sample limit (of the image, or of the
/// precincts and code-blocks a tile may hold), the packet or
/// code-block work bound or the charge for missing tiles, which more bytes
/// raise, and a refusal by the bound on the walks of tiles not kept, which the
/// refines spend together. An error of the tiles, met once every tile-part
/// fed has parsed (a tile refused by the reduction or a tile cap, a damaged
/// packet header, too many bit-planes), waits too
/// ([`Waiting::Held`]): `decode_with` parses every tile-part before it
/// decodes a tile, so a later tile-part's fault comes first. In a codestream
/// it waits until the bytes fed close the tile-parts with an `EOC`. In a
/// JP2 file boxes can follow the codestream, and the decode checks them
/// first, so it waits, and a fault of the tile-parts with it, while a box
/// there can still turn at fault. None can where the last tile-part has
/// `Psot = 0` or the tile-part chain is broken on the bytes fed, as
/// OpenJPEG then reads no box after the codestream, or once the walk there
/// meets a `jp2c` or an `XLBox` of 2^32 or more. Nor can one once the walk
/// ends on a box of length 0 of a type the decode does not check, such as
/// `xml ` (no box follows it, and its contents are never at fault), inside
/// the header of a box of length 0 whose type so far starts no type the
/// decode checks, or on a `colr` of length 0 that the decode passes, as it
/// passes with any bytes more. From there the tile-parts wait as a
/// codestream's do, but where the chain is broken on the bytes fed and the
/// `jp2c` box's length ends the box within them: the decode then reads
/// that box's contents whatever follows, so the error is final.
/// So does, in a JP2 file, a fault in a box the bytes fed end inside, which
/// more bytes can complete or change: a box cut short after the codestream,
/// a box of length 0, which runs to the end of the input, or a box other
/// than a `jp2c` cut inside its `XLBox`, judged on its type before its
/// length. A refusal of the sRGB step waits as well while a box after the
/// codestream can still turn at fault, as `decode_with` checks those boxes
/// first. A fault in a box the bytes fed hold whole is final.
/// A caller
/// who raises the packet work limit to the factor a refusal names, as
/// [`DecodeOptions::raised_for`] does, and feeds the file to a new decoder,
/// accepts up to about ten times the packet work the file needs over its
/// refines: a factor up to twice what it needs, times the five bounds of the
/// walks of tiles not kept.
///
/// The decoder is [`Send`] and [`Sync`].
pub struct IncrementalDecoder {
    /// The options `finish` decodes under.
    options: DecodeOptions,
    /// The same options with `strict` off, which `refine` decodes under.
    lenient: DecodeOptions,
    /// The bytes fed so far. They only grow: `feed` appends and nothing
    /// else changes them. Every field below rests on that, as each holds
    /// what calls found in a prefix of the bytes, which stays so in a
    /// longer input: `tried`, `decoded`, `spent` and its packet walks,
    /// `refused`, `refused_by_repeats`, `repeat_bound`, `failed` and all of
    /// [`header_kept`](Self::header_kept). A way to truncate, reset or
    /// rewrite the bytes must reset every one of them. A sample of the bytes
    /// of the main header, cut or whole, is checked against the one it was
    /// kept for: a whole one in every build (`KeptMain::holds_for`), which
    /// parses again on a change, and a cut one in a debug build only
    /// (`KeptCut::holds_for`).
    bytes: Vec<u8>,
    /// How many bytes had been fed at the last refine that decoded, or
    /// tried to: the next one waits for twice as many.
    tried: usize,
    /// How many bytes the last image `refine` returned is the decode of.
    decoded: usize,
    /// The work the refines have spent, and the packet walks they keep.
    spent: Spent,
    /// Whether a work bound refused the last refine. Only the unit tests
    /// read it; `refine` names the reason in its `Waiting`.
    #[cfg(test)]
    refused: bool,
    /// Whether the bound on the walks of tiles not kept refused it.
    refused_by_repeats: bool,
    /// The packet bound of that refine, when that bound refused it.
    repeat_bound: u64,
    /// The error a refine returned, which every later call returns.
    failed: Option<Error>,
    /// What [`header`](Self::header) keeps between its calls. A lock, so
    /// that the decoder stays [`Sync`] and `header` takes `&self`.
    header_kept: Mutex<HeaderCache>,
}

impl IncrementalDecoder {
    /// A decoder with no bytes fed yet, which decodes under `options`.
    ///
    /// # Errors
    ///
    /// Options that are invalid whatever the input, which
    /// [`decode_with`] refuses before it reads a byte, are
    /// [`Error::InvalidOptions`] here. Options that do not fit the file,
    /// such as a reduction past its levels, are found by the first decode
    /// that reads its header.
    pub fn new(options: DecodeOptions) -> Result<Self> {
        check_options(&options)?;
        let lenient = options.clone().with_strict(false);
        Ok(IncrementalDecoder {
            options,
            lenient,
            bytes: Vec::new(),
            tried: 0,
            decoded: 0,
            spent: Spent::default(),
            #[cfg(test)]
            refused: false,
            refused_by_repeats: false,
            repeat_bound: 0,
            failed: None,
            header_kept: Mutex::default(),
        })
    }

    /// Append `bytes` to the input. This only copies them; the decoding is
    /// done by [`refine`](Self::refine) and [`finish`](Self::finish).
    pub fn feed(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    /// How many bytes have been fed.
    pub fn bytes_fed(&self) -> usize {
        self.bytes.len()
    }

    /// How many bytes the last image [`refine`](Self::refine) returned is
    /// the decode of, or 0 before it has returned one.
    pub fn bytes_decoded(&self) -> usize {
        self.decoded
    }

    /// The bytes fed so far.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The decoder's options, as the caller set them: those it was made with,
    /// as the setters have changed them. [`strict`](DecodeOptions::strict) is
    /// the caller's value, as [`finish`](Self::finish) uses it, not the
    /// strict-off copy [`refine`](Self::refine) decodes under.
    ///
    /// To show an image right after a change of options, without waiting for
    /// the next refine, decode the bytes fed so far with these options and
    /// `strict` off:
    ///
    /// ```
    /// use rust_j2k::{DecodeOptions, IncrementalDecoder, decode_with};
    ///
    /// # let file = include_bytes!(concat!(
    /// #     env!("CARGO_MANIFEST_DIR"),
    /// #     "/tests/fixtures/layers/lrcp.j2k"
    /// # )).to_vec();
    /// let mut decoder = IncrementalDecoder::new(DecodeOptions::default())?;
    /// // Most of the file has arrived, and the viewer zooms out.
    /// decoder.feed(&file[..file.len() - 5]);
    /// decoder.set_resolution_reduction(1)?;
    /// let options = decoder.options().clone().with_strict(false);
    /// let image = decode_with(decoder.bytes(), &options)?;
    /// assert_eq!((image.width, image.height), (32, 32));
    /// // With `strict` on, the cut file is refused.
    /// assert!(decode_with(decoder.bytes(), decoder.options()).is_err());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// This is a decode of its own, under the bounds of these options. It
    /// spends nothing from the bounds the refines share and does not change
    /// when [`refine`](Self::refine) next decodes. The decoder keeps nothing
    /// from it, so a viewer that wants the image again keeps it itself.
    ///
    /// A decode of the bytes fed with these options is not held to the
    /// refine cadence or to the bounds the refines share, so it gives what
    /// [`decode_with`] gives on those bytes. Where a refine waits on
    /// [`MoreBytes`](Waiting::MoreBytes), [`BoundSpent`](Waiting::BoundSpent)
    /// or [`RepeatLimit`](Waiting::RepeatLimit), that can be an image, a work
    /// limit or another error. Where
    /// it waits on [`HeaderIncomplete`](Waiting::HeaderIncomplete),
    /// [`SampleLimit`](Waiting::SampleLimit),
    /// [`WorkLimit`](Waiting::WorkLimit) or
    /// [`MissingTiles`](Waiting::MissingTiles), it is the same refusal, as an
    /// error (for `HeaderIncomplete`, [`Error::Incomplete`], or, on 1 to 4
    /// bytes that start no JPEG 2000 file, the not-JPEG-2000
    /// [`Error::Codestream`]).
    ///
    /// With `strict` left on, it refuses a stream that is cut short, as
    /// [`finish`](Self::finish) does. The kind differs where the bytes end
    /// before the main header is whole: `decode_with` gives
    /// [`Error::Incomplete`], which `finish` reports as [`Error::FileFormat`]
    /// inside a JP2 file's boxes and as [`Error::Codestream`] inside the main
    /// header.
    pub fn options(&self) -> &DecodeOptions {
        &self.options
    }

    /// The header of the bytes fed so far, as
    /// [`read_header_with`](crate::read_header_with) reads it under the
    /// decoder's options with `strict` off: it describes the image
    /// [`refine`](Self::refine) returns. `Ok(None)` means the bytes fed end
    /// before the first `SOT` marker, or, in a JP2 file, inside the boxes
    /// before it, so the main header is not complete yet. In a JP2 file it
    /// can also mean that a fault of a box before the codestream is held
    /// back, as in a `jp2h` or `ftyp` of length 0, where no main header may
    /// ever come in: [`refine`](Self::refine) carries that error as
    /// [`Waiting::Held`]. An error is the
    /// one `read_header_with` gives on those bytes with `strict` off, except
    /// that an error of the tile-parts may be held back while more bytes
    /// could bring a fault that comes first (see below), so it refuses a
    /// region or reduction the file cannot take
    /// ([`Error::InvalidOptions`]), such as [`Region::Tile`]`(500)` on a
    /// one-tile file. A decoder with `strict` on can get a header here for a
    /// file that `read_header_with` under the same options refuses for what
    /// `strict` checks, such as a tile that holds a sample and has no
    /// tile-part.
    /// [`read_header`](crate::read_header)`(decoder.bytes())` reads the
    /// header without the decoder's options. The default sample limit grows
    /// with the bytes fed, so a refusal of the image's samples here
    /// ([`Error::Limit`] of kind [`Samples`](LimitKind::Samples)) can turn
    /// into a header once more bytes come in; [`refine`](Self::refine) waits
    /// on it instead ([`Waiting::SampleLimit`]). A tile over the
    /// code-blocks or precincts that limit allows a tile
    /// ([`TileCodeBlocks`](LimitKind::TileCodeBlocks),
    /// [`TilePrecincts`](LimitKind::TilePrecincts)) is refused here only
    /// once the tile-parts close (below), and then only bytes after the
    /// `EOC` can lift it. In a JP2 file this gives such a refusal only once
    /// no box after the codestream can still be checked and the tile-parts
    /// close (below). Under a ceiling of
    /// [`SampleLimit::AtMost`](crate::SampleLimit::AtMost) it does not grow,
    /// so a refusal of the image's samples here is final, and `refine`
    /// returns it as an error too, except a refusal of the sRGB step in a
    /// JP2 file, which waits while a box after the codestream can still
    /// turn at fault. A server that streams files in can refuse a sample
    /// count as soon as its main header has come in. A tile refused
    /// by a tile cap, under any sample limit, or by the reduction, is held
    /// back: this returns the header while the bytes fed do not close the
    /// tile-parts with an `EOC`, as `refine` waits on it
    /// ([`Waiting::Held`], or [`Waiting::SampleLimit`] for a refusal more
    /// bytes lift), and the refusal once they do, unless a later
    /// tile-part's fault comes first.
    ///
    /// One rule holds in every file shape on top of that: while more bytes
    /// could raise the sample cap, this holds an error met through a cap or
    /// budget stop (a fault of the tile-parts, a refusal of the reduction,
    /// or a refusal of a tile), and gives it only where the count under the
    /// largest cap meets the same stop. On a 64-bit target the default and
    /// a `Raised` limit grow with any bytes, those past the `EOC` included;
    /// on a 32-bit target no limit does. The count of the tiles
    /// reads a tile's own header, where it can meet a fault of the
    /// tile-parts or refuse the reduction, only for a tile over a cap or
    /// where it stops at its budget. So a raw codestream closed by its
    /// `EOC` holds such an error under the default limit, as does a JP2
    /// file whatever follows its codestream, and both give it at once
    /// under `AtMost` or `Unlimited`, or where the count meets it at the
    /// samples the target can address. A refusal more bytes lift is the
    /// exception above: it is given once the tile-parts close and no box
    /// after the codestream can still be checked.
    ///
    /// In a JP2 file this holds back every error of the tile-parts and the
    /// tiles while a box after the codestream can still turn at fault, as
    /// its fault comes first, and [`finish`](Self::finish) reports it. Once
    /// none can ([`Waiting::Held`] says when), the tile-parts are held as a
    /// codestream's are. That includes a walk after the codestream that
    /// ends on a `colr` of length 0 the decode passes, as it passes with
    /// any bytes more, but there a refusal more bytes lift is still held,
    /// as the `colr` is still checked. Where the tile-part chain is
    /// broken on the bytes fed and the `jp2c` box's length ends the box
    /// within them, the codestream is the same whatever follows, so the
    /// tile-parts are held as a closed codestream's are, but for a refusal
    /// more bytes lift, which is held. It holds back the errors
    /// `refine` waits on in a JP2 file's boxes too: a fault in a box after
    /// the codestream that the bytes fed end inside, and a refusal of the
    /// sRGB step while a box after the codestream can still turn at fault,
    /// or, for one more bytes lift, while a box there can still be checked.
    /// For such a refusal it gives the header with the channels as coded.
    /// A fault in a box before the codestream that more bytes can change,
    /// of length 0 or cut inside its `XLBox`, gives `Ok(None)`.
    ///
    /// While the bytes fed end before the main header is whole, a call goes on
    /// from where the last one stopped: in a JP2 file, after the last whole box
    /// before the codestream, and in the main header, after its last whole
    /// marker segment. So the calls after each feed read the boxes before the
    /// codestream and the main header about once in all, however small the
    /// pieces, with one exception: a call that finds a box of length 0 before
    /// the codestream reads the boxes from the start, as that box runs to the
    /// end of the bytes fed. Where the `jp2c` box ends inside its own main
    /// header, a call also goes on from where the last one stopped the walk
    /// of the segment and tile-part lengths after the box, which finds where
    /// the codestream ends. To resume, the decoder keeps where the last call
    /// stopped, the first `ihdr`, and what the main header's segments read so
    /// far set (its `PPM` data as offsets into the bytes fed, not a copy),
    /// until a call finds the main header whole, or an error. It is held
    /// while the main header stays cut short, whether or not `header` is
    /// called again. It takes up to
    /// about 20 bytes for each byte of `COC`, `QCC` and `RGN` segments, plus
    /// under 1 KB and 4 bytes for each component, and 24 to 48 bytes for
    /// each `PPM` segment, as their table grows by doubling. That is about
    /// 13 MB at most under the 65536 segments a main header may have.
    ///
    /// Once the main header is whole, the decoder keeps its parse for as long
    /// as it lives, and each later call shares it: nothing of the main header
    /// is parsed, hashed or copied again, so with nothing new fed a call on a
    /// main header of 16.8 MB of `PPM` data allocates 25 bytes in about 2 µs.
    /// The parse holds about 80 bytes for each component, plus the steps and
    /// precinct sizes of its overrides (8.7 MB for 16384 components each with
    /// a `COC` of 33 precinct sizes, a 97-step `QCC` and an `RGN`), and 16
    /// bytes for each `PPM` segment, but none of the `PPM` data, which is read
    /// where it is in the bytes fed. A main header refused once read whole
    /// is kept as its error, which each later call gives again. In a JP2
    /// file the boxes before the codestream are walked by each call until one
    /// finds the `jp2c` box, and by none after it: those boxes are fixed once
    /// the box is found, so a later call takes what that walk read, or the
    /// fault it found there, which it gives again. The `ftyp`
    /// codes, the `pclr`, `cmap` and `cdef` tables, the `colr` payloads
    /// and the boxes the metadata reports (`xml `, `uuid`, `jp2i`, `uinf` and
    /// its UUIDs, the first `rreq`) are read once, by the first call that
    /// finds the `jp2c` box, and each later header shares their lists
    /// ([`MetadataList`](crate::MetadataList)), tables and payloads
    /// ([`Payload`](crate::Payload)). Under
    /// [`ColorOutput::Srgb`](crate::ColorOutput::Srgb), what the plan read of
    /// an ICC profile and the transform it built are kept too. After the first
    /// call that finds the `jp2c` box, a call walks none of the boxes before
    /// it: with 2 million empty `free` boxes there, a later call takes about
    /// 2.4 µs, and with 100000 `xml ` boxes and a `cmap` too short for its
    /// palette, it gives the error again and allocates 328 bytes. It goes
    /// over the records of the header boxes kept below, about 0.5 ns each
    /// (50 µs for 100000 `bpcc` children of a `jp2h`). The first
    /// call that finds the `jp2c` box and passes its checks keeps a 24-byte
    /// record for each header box (`bpcc`, `pclr`, `cmap`, `cdef`) in or
    /// after `jp2h`, and for each `res ` in it, which later calls share; a
    /// `colr` is held once, in the metadata's list, and a child of another
    /// type gets nothing. What a header builds for each call is
    /// what depends on the options: entries for each output channel in
    /// `components`, `channels` and `channel_mapping`, which the header holds,
    /// 20 to 26 bytes a channel. There are at most 16384 output channels, one
    /// for each component without a palette: such a header holds 320 KiB, and
    /// a call allocates 655 KB with raw channels. With a `cdef` of 16384
    /// entries a call allocates at most 2.47 MB, under `Srgb` with all
    /// labeled color (2.21 MB when only 3 are); 1.59 MB under the default
    /// `AsCoded`. Under `Srgb` with a `cdef` that labels all 16384 channels
    /// as color, each call takes about 1.4 ms (0.8 ms under `AsCoded`), as the
    /// plan reads the `cdef` once for the color numbers. A palette's 255
    /// columns take 6.5 KB. The walk that finds where the codestream ends and
    /// the walk of the boxes after it go on from where the last call left
    /// them, and the header boxes after the codestream (`colr`, `jp2h` and the
    /// like) are read once, as the walk reaches them. A last box of length 0
    /// there runs to the end of the bytes fed: a `jp2h` is read on from its
    /// last whole child, a `colr`, `pclr`, `cmap` or `cdef` that passed is not
    /// read again, and any other is checked on at most its first 258 bytes.
    /// Such a box of a type the metadata reports (`xml `, `uuid`, `jp2i`,
    /// `uinf`, `rreq`) is left out of the header, as more bytes can still
    /// change it; [`finish`](Self::finish) and [`refine`](Self::refine)
    /// report it. Fed 4 KiB at a time, a last `xml ` box of length 0 of 16 MiB
    /// takes 6 to 14 ms over 4097 calls, one to a few reads of the file, most
    /// of it the calls' own cost of about 2 µs each, and a million 8-byte
    /// `xml ` boxes take 37 to 75 ms over 2049 calls, under one read. So once
    /// a call has found the `jp2c` box, a call costs the child of such a
    /// `jp2h` the input ends inside, plus the tile-parts, boxes and children
    /// fed since. A caller who feeds a file in small pieces can stop calling
    /// `header` once it has a header, or call it less often. For the tiles
    /// over a cap under the main header, the decoder keeps what the last call
    /// found: the walk of the tile-parts and the counts of the tiles' own
    /// headers. A call goes on from there, so the calls after each
    /// feed walk the tile-parts about once in all, and each call costs up to
    /// the read's budget besides. The header of a tile-part not yet fed in
    /// full, or of a last tile-part whose `Psot` is 0, is read again on each
    /// call. A call that refuses a tile, stops at a budget, or meets a tile
    /// whose own tile-part header is at fault also looks for the error the
    /// decode would give for the tile-parts first, as `read_header_with` does.
    /// That walk is kept too: a call walks the tile-parts fed since the last,
    /// checking each tile's header as it reads it. On a window of 1530 tiles of
    /// a 235 MB file of 16.7 million tile-parts, calls after each 256 KiB fed
    /// take 66 ms in all; with its tile 0 refused and read alone, calls after
    /// each 1 MiB fed take 170 ms. With tile 1's own header at fault as well
    /// they take 1.8 ms: the walk stops at that header and is kept there, so a
    /// call reads only the tile-part at fault, and the count under the largest
    /// cap that decides to hold the fault passes on the main header alone, so
    /// it runs once. The walk of the tile-parts and the counts of the tiles'
    /// own headers, about 140 bytes for each tile counted under its own header
    /// and up to 9 bytes for each other tile: a byte for each tile of the grid,
    /// and 8 for each tile up to the last one the selection reads, where the
    /// walk notes where its first tile-part starts (about 576 KiB at 65535
    /// tiles), are kept until the options change, which drops them, as they
    /// depend on the selection and the reduction. They are keyed on the
    /// `MainKey` of the main header's kept parse, which no call hashes again.
    /// Where a call checks a stop against the count under the largest cap,
    /// that count goes on from the same kept walk and counts,
    /// and its answer is kept until the options change, for where the
    /// codestream ends (its `EOC`, or with no end found yet the end of the
    /// bytes fed), so bytes after the `EOC` do not count it again. A count that
    /// passes with no tile read over a cap under the main header reads no
    /// tile-part, so its answer is kept for any end, and the calls after it
    /// neither count again nor walk to the codestream's end. The walk that
    /// finds where the codestream ends is kept with it, a few dozen bytes, over
    /// a change of options. The walk for the decode's error, once it has run,
    /// is kept over a change of options, as it depends on none of them, with
    /// its heap as `read_header_with` documents it (up to 14 bytes a tile of
    /// the grid, and the coding of each tile that later tile-parts restate with
    /// headers that differ). For the tiles, nothing is kept for a file whose
    /// tiles' sizes show them within the caps; otherwise a few hundred bytes,
    /// plus the counts above. In a JP2 file the walks past the boxes before the
    /// codestream are kept from the first call, a change of options included,
    /// for as long as the decoder lives: 2512 bytes and up to five error
    /// messages, 184 bytes for what the walk read of the boxes before the
    /// codestream, the 24-byte records of the header boxes above (at most 3.2
    /// bytes for each byte of those boxes, plus 128 bytes), and the boxes the
    /// metadata reports. Each such box is read once, by the first call that
    /// finds it whole, and kept in the lists that every later header shares
    /// ([`MetadataList`](crate::MetadataList)), so a call reads only the
    /// boxes fed since the last, and one with nothing new peaks at 56 bytes
    /// allocated, and the header it returns holds 44 bytes of its own for the
    /// lists, measured. A box is kept as an entry of 24 bytes (40 for a `uuid`,
    /// 56 for a `uinf`; on a 32-bit target 20, and 36 for both) and, for a
    /// payload of over 15 bytes, its bytes, in an allocation shared with the
    /// payloads read in the same call, behind a 16-byte header (8 on a 32-bit
    /// target). That is about 3 bytes at most for each byte of such boxes fed,
    /// whatever the pieces: a million 8-byte `xml ` boxes after the codestream
    /// keep 25.8 MB, 3.1 bytes for each byte of them, and a million of 9 bytes
    /// 2.7, fed 4 KiB or one box at a time. Fed 4 KiB at a time, the 2049 calls
    /// on the 8-byte boxes take under one read of the file in all. The first
    /// `rreq` is kept as an entry of 32 bytes for each standard feature and 40
    /// for each vendor feature (24 and 36 on a 32-bit target), with its masks
    /// held as payloads are: at most about 4.6 MiB more, read once and shared
    /// the same way. A palette is kept as 4 bytes for each entry of each
    /// column, at most about 1 MiB more, a `cdef` as 10 bytes an entry and an
    /// `ftyp` as 4 bytes a code. A call made while another thread is in one
    /// reads from the start.
    ///
    /// # Errors
    ///
    /// The error [`read_header_with`](crate::read_header_with) gives with
    /// `strict` off on the bytes fed: a fault in the boxes, the main header or
    /// the tile-parts it reads ([`Error::Codestream`], [`Error::Marker`],
    /// [`Error::FileFormat`], [`Error::Unsupported`]), options that do not fit
    /// the file ([`Error::InvalidOptions`]), or a limit ([`Error::Limit`]).
    /// [`Error::Incomplete`] is `Ok(None)` instead, and so is the
    /// not-JPEG-2000 [`Error::Codestream`] that `read_header_with` gives on 1
    /// to 4 bytes that start neither `SOC` nor the signature box, since a
    /// longer input can still be a JP2 file with a damaged signature box. An
    /// error held back as above is not returned.
    pub fn header(&self) -> Result<Option<Header>> {
        // A call on another thread holding the lock reads from the start. A
        // call that panicked may have left the walk half done, so it is
        // dropped.
        let mut kept = match self.header_kept.try_lock() {
            Ok(kept) => Some(kept),
            Err(TryLockError::Poisoned(poisoned)) => {
                let mut kept = poisoned.into_inner();
                *kept = HeaderCache::default();
                self.header_kept.clear_poison();
                Some(kept)
            }
            Err(TryLockError::WouldBlock) => None,
        };
        match read_header_streamed(&self.bytes, &self.lenient, kept.as_deref_mut()) {
            Ok(header) => Ok(Some(header)),
            Err(Error::Incomplete(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Decode at a reduction of `levels` from now on: the
    /// [`resolution_reduction`](DecodeOptions::resolution_reduction) of the
    /// later refines and of [`finish`](Self::finish).
    ///
    /// The packet walks do not depend on the reduction, which decides only
    /// the code-blocks a decode charges for the resolutions it drops, so
    /// the walks kept are reused: each tile goes on from where its walk
    /// stopped, and is charged the code-blocks of the new reduction. A
    /// larger reduction has a smaller image, so the walks kept may no longer
    /// fit in the room for them (see [`IncrementalDecoder`]). Then the next
    /// refine that decodes lets go of the walks it reads that no longer fit,
    /// and walks those tiles from the start until there is room; those walks
    /// are charged as
    /// [`set_max_quality_layers`](Self::set_max_quality_layers) describes.
    /// Setting the
    /// reduction the decoder already has changes nothing. A change does not
    /// make the next refine decode sooner: it still waits for the bytes fed
    /// to double since the last try. For an image now, see
    /// [`options`](Self::options). It clears an error an earlier refine
    /// returned, as the new options may not give it.
    ///
    /// # Errors
    ///
    /// Options invalid whatever the input are [`Error::InvalidOptions`], as
    /// in [`new`](Self::new), and leave the decoder as it was.
    pub fn set_resolution_reduction(&mut self, levels: u8) -> Result<()> {
        if self.options.resolution_reduction == levels {
            return Ok(());
        }
        self.set(self.options.clone().with_resolution_reduction(levels))
    }

    /// Decode the first `layers` quality layers from now on: the
    /// [`max_quality_layers`](DecodeOptions::max_quality_layers) of the
    /// later refines and of [`finish`](Self::finish).
    ///
    /// The packet walks kept were read under the old layer cap, which
    /// decides the coding passes they keep, so the next refine that decodes
    /// lets them go and walks each tile again from the start. Those walks
    /// are charged as walks of tiles not kept (see [`IncrementalDecoder`]),
    /// so changing the options back and forth cannot buy more than a few
    /// packet bounds of work. Setting the layer cap the decoder already has
    /// changes nothing. As with
    /// [`set_resolution_reduction`](Self::set_resolution_reduction), the
    /// change does not make the next refine decode sooner, and it clears an
    /// error an earlier refine returned.
    ///
    /// # Errors
    ///
    /// `Some(0)` is [`Error::InvalidOptions`], and leaves the decoder as it
    /// was.
    pub fn set_max_quality_layers(&mut self, layers: Option<u16>) -> Result<()> {
        if self.options.max_quality_layers == layers {
            return Ok(());
        }
        self.set(self.options.clone().with_max_quality_layers(layers))
    }

    /// Decode `region` from now on: the [`region`](DecodeOptions::region)
    /// of the later refines and of [`finish`](Self::finish).
    ///
    /// The packet walks do not depend on the region, so the walks kept are
    /// reused: a tile the new region reads goes on from where its walk
    /// stopped, and the walks of the tiles it does not read stay for a
    /// later change back. When a smaller region leaves the walks kept past
    /// the memory they may hold (see [`IncrementalDecoder`]), the next
    /// refine that decodes lets go of the walks of the tiles it does not
    /// read until the rest fit, or none is left to let go; a later walk of
    /// those tiles is charged as
    /// [`set_max_quality_layers`](Self::set_max_quality_layers)
    /// describes. As there, the change does not make the next refine decode
    /// sooner, and it clears an error an earlier refine returned.
    ///
    /// # Errors
    ///
    /// An empty window is [`Error::InvalidOptions`], and leaves the decoder
    /// as it was.
    pub fn set_region(&mut self, region: Region) -> Result<()> {
        if self.options.region == region {
            return Ok(());
        }
        self.set(self.options.clone().with_region(region))
    }

    /// Decode under `options` from now on, which differ from the decoder's
    /// in the reduction, the layer cap or the region.
    fn set(&mut self, options: DecodeOptions) -> Result<()> {
        check_options(&options)?;
        self.lenient = options.clone().with_strict(false);
        self.options = options;
        self.failed = None;
        // What the header read kept is for the old selection, apart from
        // its walk for the decode's error for the tile-parts.
        self.header_kept
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .clear_selection();
        Ok(())
    }

    /// Decode the bytes fed so far. This decodes at least each time they
    /// have doubled since it last decoded or tried to, and may decode more
    /// often.
    ///
    /// [`Refined::Image`] is the image [`decode_with`] gives with
    /// [`strict`](DecodeOptions::strict) off on all the bytes fed, and its
    /// [`report`](Image::report) lists what they do not hold yet.
    /// [`Refined::Waiting`] means there is no new image yet, and says why
    /// (see [`Waiting`]): too few bytes have come in since the last try, the
    /// main header is not whole, or the sample limit, a work bound, the
    /// charge for missing tiles or the bound on the walks done again refused
    /// the decode. [`Refined::image`] gives the image or `None`, for a
    /// caller who does not need the reason.
    ///
    /// A refine parses the main header again. On a main header of 16.8 MB of
    /// `PPM` data (4.19 million empty records), a refine that decodes takes
    /// about 64 ms and allocates about 64 KB (31 KB peak). One that only
    /// waits for the bytes to double allocates nothing and takes under 1 µs.
    ///
    /// # Errors
    ///
    /// An error is one that more bytes cannot replace (see
    /// [`IncrementalDecoder`]): a fault in the boxes, the main header or the
    /// tile-parts ([`Error::Codestream`], [`Error::Marker`],
    /// [`Error::FileFormat`], [`Error::Unsupported`]), options that do not fit
    /// the file ([`Error::InvalidOptions`]), or a limit more bytes do not lift
    /// ([`Error::Limit`]), such as an image too large for the target to
    /// address, or a refusal of the image under
    /// [`SampleLimit::AtMost`](crate::SampleLimit::AtMost). A refusal more
    /// bytes can lift, and an error they can replace, are
    /// [`Refined::Waiting`] instead.
    ///
    /// Any error is the one `decode_with` gives on those bytes, and more
    /// bytes will not clear it: each later call returns it again, until a
    /// change of options. A refusal by a bound only the refines have can
    /// stand in for an error that block decoding, the wavelet or assembly
    /// would meet in a tile the refine did not decode: the refine waits
    /// where `decode_with` fails, and `finish` reports that error. Those
    /// bounds are what the earlier refines left of the code-block bound
    /// ([`BoundSpent`](Waiting::BoundSpent)) and the bound on the walks done
    /// again ([`RepeatLimit`](Waiting::RepeatLimit)). A
    /// [`WorkLimit`](Waiting::WorkLimit) never stands in for an error.
    pub fn refine(&mut self) -> Result<Refined> {
        if let Some(error) = &self.failed {
            return Err(error.clone());
        }
        let fed = self.bytes.len();
        let until = self.tried.saturating_mul(2).max(1);
        if fed < until {
            return Ok(Refined::Waiting(Waiting::MoreBytes { until }));
        }
        self.tried = fed;
        // The ledger lives for the decode alone, so the decoder holds no
        // `Cell` between calls. Only the walks move into it: if the decode
        // panics, the code-block work spent stays, and the walks start
        // again.
        let spent = Spent {
            walks: std::mem::take(&mut self.spent.walks),
            ..self.spent
        };
        let ledger = Ledger::over(spent, fed as u64);
        let decoded = decode_metered(&self.bytes, &self.lenient, Some(&ledger));
        debug_assert!(!decoded.as_ref().is_err_and(Error::is_strict_only));
        let refusal = ledger.work_refused();
        let held = ledger.held();
        #[cfg(test)]
        {
            self.refused = refusal.is_some();
        }
        self.refused_by_repeats = ledger.repeats_refused();
        self.repeat_bound = ledger.repeat_bound();
        self.spent = ledger.into_spent();
        let waiting = match decoded {
            Ok(image) => {
                self.decoded = fed;
                return Ok(Refined::Image(image));
            }
            // More bytes can complete the header, and raise the work
            // bounds.
            Err(Error::Incomplete(_)) => Waiting::HeaderIncomplete {},
            // The bound on the walks of tiles not kept refuses as the packet
            // walk does, but its error names the packet bound, which is not
            // what refused.
            Err(Error::Limit(_)) if self.refused_by_repeats => Waiting::RepeatLimit {},
            Err(Error::Limit(limit)) => match refusal {
                Some(Refusal::MissingTiles) => Waiting::MissingTiles { limit },
                Some(Refusal::Work) => Waiting::WorkLimit { limit },
                Some(Refusal::BoundSpent) => Waiting::BoundSpent { limit },
                // The sample limit, and the code-blocks and precincts a tile
                // may hold, grow with the bytes too, but only a refusal that
                // can be lifted waits.
                None if lifts_with_bytes(&limit) => Waiting::SampleLimit { limit },
                None if held => Waiting::Held {
                    error: Error::Limit(limit),
                },
                None => return Err(self.fail(Error::Limit(limit))),
            },
            // An error of the tiles while a later tile-part may yet hold a
            // fault, which the decode gives first.
            Err(error) if held => Waiting::Held { error },
            Err(error) => return Err(self.fail(error)),
        };
        Ok(Refined::Waiting(waiting))
    }

    /// Keep `error` for every later refine, and return it.
    fn fail(&mut self, error: Error) -> Error {
        self.failed = Some(error.clone());
        error
    }

    /// The input has ended: decode all of it under the decoder's options,
    /// as [`decode_with`] does.
    ///
    /// With [`strict`](DecodeOptions::strict) on, the default, a file cut
    /// short is refused as `decode_with` refuses it. With `strict` off, it
    /// gives the image the bytes hold, with a report of what is missing. In
    /// both cases, a file that ends before its main header is whole, which
    /// [`refine`](Self::refine) waits on, is truncated now:
    /// [`Error::FileFormat`] when it ends inside the boxes of a JP2 file
    /// before its codestream, and [`Error::Codestream`] when it ends inside
    /// the codestream's main header, or, where the bytes do not start the
    /// signature box, too soon to tell a codestream from a JP2 file. Input of
    /// 1 to 4 bytes that start neither `SOC` nor the signature box is
    /// [`Error::Codestream`] too, saying it is not JPEG 2000. A JP2
    /// file whose `pclr`, `cmap` or `cdef` boxes are malformed is refused for
    /// that with [`Error::FileFormat`] once its `jp2c` box header is in, by
    /// `refine`, [`header`](Self::header) and `finish` alike, even when the
    /// main header is cut.
    ///
    /// This is a decode of its own, also after a `refine` has returned an
    /// error: under strict options it may refuse the bytes for an earlier
    /// fault, such as the data ending, than the one `refine` found.
    ///
    /// `finish` borrows the decoder and keeps nothing from the call, so it
    /// can be called again and gives the same result. When it refuses a
    /// work limit, [`into_bytes`](Self::into_bytes) gives the bytes back to
    /// decode with the limit raised.
    ///
    /// # Errors
    ///
    /// The errors of [`decode_with`] under the decoder's options, except that
    /// a file that ends before its main header is whole is
    /// [`Error::FileFormat`] or [`Error::Codestream`] (above), not
    /// [`Error::Incomplete`].
    pub fn finish(&self) -> Result<Image> {
        match decode_with(&self.bytes, &self.options) {
            Err(Error::Incomplete(why)) => {
                let in_boxes = !self.bytes.starts_with(&[0xFF, 0x4F])
                    && jp2::looks_like_jp2(&self.bytes)
                    && matches!(
                        jp2::parse(&self.bytes, &self.options.packet_work_limit),
                        Err(Error::Incomplete(_))
                    );
                let why = if self.bytes.is_empty() {
                    why.message().to_owned()
                } else {
                    format!("the input is truncated: {why}")
                };
                Err(if in_boxes {
                    Error::file_format(why)
                } else {
                    Error::codestream(why)
                })
            }
            decoded => decoded,
        }
    }

    #[cfg(any(test, feature = "__fuzz"))]
    /// A decoder whose earlier refines spent `blocks` of the code-block
    /// work, as the unit tests set it up (see [`crate::fuzz`]).
    pub(crate) fn with_code_block_work_spent(options: DecodeOptions, blocks: u64) -> Result<Self> {
        let mut decoder = Self::new(options)?;
        decoder.spent.blocks = blocks;
        Ok(decoder)
    }

    #[cfg(any(test, feature = "__fuzz"))]
    /// The code-block work the refines have spent, and the code-block
    /// bound of the last decode a refine tried, when that decode read the
    /// main header and has a bound (see [`crate::fuzz`]).
    pub(crate) fn code_block_work(&self) -> (u64, Option<u64>) {
        (self.spent.blocks, self.spent.bound)
    }

    #[cfg(any(test, feature = "__fuzz"))]
    /// The packet visits the walks of tiles not kept have spent over the
    /// refines; the packet bound of the last refine that tried, when the
    /// bound on those walks refused it; and how many tiles have a walk too
    /// large to keep (see [`crate::fuzz`]).
    pub(crate) fn repeat_work(&self) -> (u64, Option<u64>, usize) {
        let bound = self.refused_by_repeats.then_some(self.repeat_bound);
        (self.spent.repeats, bound, self.spent.walks.kept().1)
    }

    /// Consumes the decoder and returns the bytes fed.
    ///
    /// After [`finish`](Self::finish) refuses a work limit, decode these
    /// with [`decode_with`], or feed them to a new decoder, under options
    /// with the limit raised.
    #[must_use]
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

impl fmt::Debug for IncrementalDecoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IncrementalDecoder")
            .field("options", &self.options)
            .field("bytes_fed", &self.bytes.len())
            .field("bytes_decoded", &self.decoded)
            .finish_non_exhaustive()
    }
}

// The decoder can be shared and sent between threads, and a panic in one
// of its calls leaves nothing half-borrowed.
const _: () = {
    const fn holds<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
    holds::<IncrementalDecoder>();
};

/// What [`IncrementalDecoder::refine`] gives when it does not fail: an
/// image of the bytes fed so far, or why it has none yet.
///
/// [`image`](Self::image) drops the reason:
/// `decoder.refine()?.image()` is the image or `None`.
///
/// ```
/// use rust_j2k::{DecodeOptions, IncrementalDecoder, Refined, Waiting};
///
/// # let file = include_bytes!(concat!(
/// #     env!("CARGO_MANIFEST_DIR"),
/// #     "/tests/fixtures/layers/lrcp.j2k"
/// # )).to_vec();
/// let mut decoder = IncrementalDecoder::new(DecodeOptions::default())?;
/// decoder.feed(&file[..20]);
/// // 20 bytes end inside the SIZ marker segment.
/// assert!(matches!(
///     decoder.refine()?,
///     Refined::Waiting(Waiting::HeaderIncomplete { .. })
/// ));
/// decoder.feed(&file[20..30]);
/// // The refine tried at 20 bytes, so the next try is at 40 at the latest.
/// assert!(matches!(
///     decoder.refine()?,
///     Refined::Waiting(Waiting::MoreBytes { until: 40, .. })
/// ));
/// decoder.feed(&file[30..]);
/// match decoder.refine()? {
///     Refined::Image(image) => println!("{}x{}", image.width, image.height),
///     Refined::Waiting(why) => println!("no image yet: {why:?}"),
///     _ => {}
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
// The image is what most refines that decode return, unboxed as
// `Option<Image>` was: a box would cost an allocation per image and a
// dereference at every match, to shrink a value that is moved once.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Refined {
    /// The image [`decode_with`] gives with
    /// [`strict`](DecodeOptions::strict) off on the bytes fed so far, with
    /// its [`report`](Image::report) of what they do not hold yet.
    Image(Image),
    /// No new image, and why.
    Waiting(Waiting),
}

impl Refined {
    /// The image, or `None` when the refine waits, for a caller who does
    /// not need the reason.
    #[must_use]
    pub fn image(self) -> Option<Image> {
        match self {
            Refined::Image(image) => Some(image),
            Refined::Waiting(_) => None,
        }
    }
}

/// Why [`IncrementalDecoder::refine`] gave no image.
///
/// Each of these may clear as more bytes come in, so none is an error. A
/// [`Held`](Self::Held) may give way to an earlier fault, in a later
/// tile-part or a JP2 box, and an
/// image can still follow it, for example where a later tile-part's `POC`
/// changes which packets the decode reads. Once the input has
/// ended, [`finish`](IncrementalDecoder::finish) decodes
/// all of it and reports a limit that still refuses it. To decode the bytes
/// fed now, decode them on their own, as
/// [`options`](IncrementalDecoder::options) shows:
/// `decode_with(decoder.bytes(), &decoder.options().clone().with_strict(false))`.
///
/// The enum and its struct-like variants are `#[non_exhaustive]`, so a
/// `match` names their fields with `..` and has a `_` arm:
///
/// ```
/// use rust_j2k::{DecodeOptions, IncrementalDecoder, Refined, Waiting};
///
/// # let file = include_bytes!(concat!(
/// #     env!("CARGO_MANIFEST_DIR"),
/// #     "/tests/fixtures/layers/lrcp.j2k"
/// # )).to_vec();
/// let mut decoder = IncrementalDecoder::new(DecodeOptions::default())?;
/// for piece in file[..30].chunks(10) {
///     decoder.feed(piece);
///     let Refined::Waiting(why) = decoder.refine()? else {
///         continue;
///     };
///     match why {
///         // `until` is a total of bytes fed, not the bytes still to come.
///         Waiting::MoreBytes { until, .. } => {
///             let more = until - decoder.bytes_fed();
///             println!("the next try is at {until} bytes, {more} from now");
///         }
///         Waiting::HeaderIncomplete { .. } => println!("the main header is not in yet"),
///         Waiting::RepeatLimit { .. } => println!("decode the bytes fed now"),
///         Waiting::BoundSpent { .. } => println!("decode the bytes fed now"),
///         Waiting::WorkLimit { limit, .. } => println!("{limit}"),
///         _ => println!("{why:?}"),
///     }
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Waiting {
    /// The refine did not decode: no bytes have been fed, or the bytes fed
    /// have not doubled since the last refine that decoded or tried to.
    #[non_exhaustive]
    MoreBytes {
        /// The total of bytes fed at which a refine decodes again, at the
        /// latest: twice those fed at the last try, or 1 before any. It
        /// counts from the start of the input, not from the bytes fed now.
        until: usize,
    },
    /// The main header is not whole yet: the bytes fed end before the first
    /// `SOT` marker, or, in a JP2 file, inside the boxes before it, or they
    /// are 1 to 4 bytes that start no JPEG 2000 file.
    /// [`header`](IncrementalDecoder::header) returns `Ok(None)` for the
    /// same bytes, and also for a held fault of a box before a JP2 file's
    /// codestream, which `refine` gives as [`Held`](Waiting::Held).
    #[non_exhaustive]
    HeaderIncomplete {},
    /// The sample limit ([`DecodeOptions::sample_limit`]) refused the image,
    /// or a tile of more code-blocks or precincts than it allows a tile
    /// ([`LimitKind::TileCodeBlocks`], [`LimitKind::TilePrecincts`]).
    /// The default limit and a [`Raised`](crate::SampleLimit::Raised) one
    /// grow with the bytes fed, so more bytes may admit it. The
    /// detail is the one [`decode_with`] gives for the bytes fed, with its
    /// [`retry_with`](LimitDetail::retry_with). A retry can still meet a
    /// fixed limit, such as the address space, on the way. The detail's
    /// [`refused_at`](LimitDetail::refused_at) describes the bytes fed so
    /// far: a later tile-part can change which tile is refused.
    ///
    /// Only a refusal that more bytes can lift waits: one with a
    /// [`retry_with`](LimitDetail::retry_with). A ceiling of
    /// [`AtMost`](crate::SampleLimit::AtMost) does not grow, and a refusal past
    /// what the target can address ([`LimitKind::AddressSpace`]) is lifted
    /// by no limit, so neither is a wait: `refine` returns it as an error,
    /// and every later `refine` returns it again, whatever is fed, until a
    /// change of options. A tile's refusal of either sort waits as
    /// [`Held`](Self::Held) until the tile-parts close, and a
    /// later tile's cap refusal met while a refine counts the code-block
    /// work ends the count as [`BoundSpent`](Self::BoundSpent).
    #[non_exhaustive]
    SampleLimit {
        /// The refusal, as an error would carry it.
        limit: LimitDetail,
    },
    /// The bytes fed cost more work than the packet work bound
    /// ([`LimitKind::PacketWork`]) or the code-block work bound
    /// ([`LimitKind::CodeBlockWork`]) allows: a decode of them on its own is
    /// refused too. Both bounds grow with the bytes fed, so more bytes may
    /// admit them.
    ///
    /// The detail is the one [`decode_with`] gives for the bytes fed, with
    /// its [`retry_with`](LimitDetail::retry_with).
    /// [`DecodeOptions::raised_for`] applies it, for a new decoder or a
    /// decode of [`into_bytes`](IncrementalDecoder::into_bytes).
    ///
    /// A code-block `WorkLimit` comes only where the refine decoded every
    /// tile before the one the whole bound refuses. A refine that earlier
    /// refines cut short does not decode the tiles past the cut, and where
    /// the whole bound refuses a later tile it waits on
    /// [`BoundSpent`](Self::BoundSpent) instead.
    #[non_exhaustive]
    WorkLimit {
        /// The refusal, as an error would carry it.
        limit: LimitDetail,
    },
    /// The earlier refines have spent the code-block work bound
    /// ([`LimitKind::CodeBlockWork`]). The refines share that bound (see
    /// [`IncrementalDecoder`]), and each decodes the code-blocks again, so
    /// what they spent is cut from the bound of the next. The refine passed
    /// what was left of the bound at a tile, the cut, whose work fits the
    /// whole bound after the tiles before it, so it was refused for what was
    /// spent before it. It did not decode the tiles from the cut on.
    ///
    /// Decode the bytes fed now, but that decode can still be refused or
    /// fail. The refine counts the work of the tiles after the cut without
    /// decoding their code-blocks. Where the count ends with the file, the
    /// work fits the whole bound, and that decode can still give another
    /// error, a packet-work limit included. Where the whole bound refuses a
    /// later tile, the detail's [`refused_at`](LimitDetail::refused_at)
    /// gives that tile and its work, and that decode is refused there, with
    /// the same `refused_at`, or fails first in a tile the refine did not
    /// decode. `decode_with` decodes each tile whole before the
    /// next, so the code-blocks the refine skipped, at the cut and after it,
    /// can hold the error `decode_with` meets first. An error in a later
    /// tile's header or packets, or a packet-work refusal of its walk, ends
    /// the count too, and the refine waits here rather than return it. To
    /// count, the refine walks the packets of the tiles after the cut, and
    /// the walks of tiles not kept spend the bound on the walks done again
    /// that the refines share; if that bound refuses a walk, the refine
    /// waits on [`RepeatLimit`](Self::RepeatLimit), not here.
    ///
    /// Raising the code-block limit is not the way out where the count ends
    /// with the file: the bytes fed pass the code-block bound they have.
    /// Decode them now,
    /// `decode_with(decoder.bytes(), &decoder.options().clone().with_strict(false))`
    /// (see [`options`](IncrementalDecoder::options)), or start a new
    /// decoder. A viewer that streams the file is better served by the
    /// decode of the bytes fed: a new decoder starts without the packet
    /// walks this one keeps. Later refines of this decoder may wait on this
    /// too, though more bytes raise the bound, and `finish` decodes under a
    /// bound of its own. The detail's
    /// [`retry_with`](LimitDetail::retry_with) is `None`.
    #[non_exhaustive]
    BoundSpent {
        /// The refusal, as an error would carry it.
        limit: LimitDetail,
    },
    /// The charge for missing tiles passed the packet work bound: each
    /// tile-component of a tile that has not come in yet costs a step,
    /// before any tile is decoded. Tiles that come in lower the charge, and
    /// more bytes raise the bound. The detail is the refusal's, of kind
    /// [`LimitKind::PacketWork`], as a decode of the bytes fed on its own
    /// gives it.
    #[non_exhaustive]
    MissingTiles {
        /// The refusal, as an error would carry it.
        limit: LimitDetail,
    },
    /// The bound on the packet walks the refines do again is spent: the
    /// walks of tiles whose walk is too large to keep, and of walks started
    /// again (see [`IncrementalDecoder`]). All the refines spend it
    /// together, up to four times the packet bound of a decode of the bytes
    /// fed, so a refine that would walk such a tile again waits. More bytes
    /// raise it only as they raise the packet bound, so on a small file it
    /// can stay spent for the rest of the stream. Between due refines every
    /// call returns [`MoreBytes`](Self::MoreBytes), so this shows only on a
    /// refine that is due. A decode of the bytes fed now (see
    /// [`options`](IncrementalDecoder::options)) is not held to this bound
    /// and may give an image. A decoder made with a higher
    /// [`packet_work_limit`](DecodeOptions::packet_work_limit) has a higher
    /// bound.
    #[non_exhaustive]
    RepeatLimit {},
    /// The decode of the bytes fed fails with `error`, but more bytes can
    /// still put an earlier error, or an image, in its place: a fault in a
    /// later tile-part, or in a JP2 box still to come or still arriving. In a
    /// codestream, the next refine that decodes once the `EOC` is in gives
    /// the final answer. In a JP2 file it does once that `EOC` is in and no
    /// box after the codestream can still turn at fault; otherwise
    /// [`finish`](IncrementalDecoder::finish) does, under the decoder's
    /// options: with `strict` on it can give a stricter error than this
    /// one.
    ///
    /// `error` is the one [`decode_with`] gives with `strict` off for the
    /// bytes fed. Once every tile-part fed has parsed, it is a tile refused
    /// by the reduction
    /// ([`Error::InvalidOptions`]) or by a tile cap more bytes do not lift
    /// ([`Error::Limit`], under [`AtMost`](crate::SampleLimit::AtMost) or past
    /// the address space), or an error in its packets or code-blocks, such
    /// as a damaged packet header or too many bit-planes. In a JP2 file it
    /// can also be a fault of the tile-parts themselves, such as a `COC` for
    /// a component the image does not have: every error from the tile-parts
    /// on waits there while a box after the codestream can still turn at
    /// fault.
    ///
    /// In a JP2 file it can also be an error of the boxes that more bytes can
    /// replace, met before any tile-part is parsed: a fault in a box the
    /// bytes fed end inside, cut short after the codestream, cut inside its
    /// `XLBox`, or of length 0
    /// (which runs to the end of the input) where it depends on the bytes
    /// still to come, or a refusal of the sRGB step, which a fault in a box
    /// still to come after the codestream comes before. A fault of a whole
    /// child of a `jp2h` of length 0 before the codestream, and a refusal of
    /// the sRGB step where no box after the codestream can still turn at
    /// fault, are final.
    ///
    /// A codestream closes once the bytes fed reach the `EOC` after its
    /// last tile-part. Then the next refine that decodes returns the error
    /// `decode_with` gives, this one or a fault, and every later refine
    /// returns it again; where no refine decodes after that,
    /// [`finish`](IncrementalDecoder::finish) reports it. A last
    /// tile-part whose `Psot` is 0 runs to the end of the input, which may
    /// grow, so it does not close: `refine` waits until
    /// [`finish`](IncrementalDecoder::finish) reports the error. A JP2 file
    /// can have boxes after its codestream, which the decode checks first,
    /// so it does not close while one can still turn at fault. None can
    /// once the walk after the codestream meets a `jp2c` or an `XLBox` of
    /// 2^32 or more, nor where the last tile-part has `Psot` 0 or the
    /// tile-part chain is broken on the bytes fed, as the decode then reads
    /// no box there. From there a fault of its
    /// tile-parts is final, and an error in a tile waits until they close,
    /// as in a codestream. Where the chain is broken on the bytes fed, and
    /// the `jp2c` box's length ends it within them, the decode reads that
    /// box's contents whatever follows, so the file closes there. A box of
    /// length 0 there is read while under 2^32 bytes follow it, so it keeps
    /// the file open, unless the decode does not check its type, such as
    /// `xml `: no box follows it, and its contents are never at fault. Nor
    /// does one where the input ends inside its header, once its type so
    /// far starts no type the decode checks. A `colr` of length 0 that the
    /// decode passes does not keep it open either, as it passes with any
    /// bytes more.
    ///
    /// More bytes can replace the error with one that comes earlier in the
    /// input, and an image can still follow, for example where a later
    /// tile-part's `POC` changes which packets the decode reads, so that it
    /// no longer reads the one that failed. A caller that stops here gives
    /// up on such a file.
    /// [`header`](IncrementalDecoder::header) holds the error back while
    /// `refine` waits on it. It can hold an error past that too: in every
    /// file shape, while more bytes could raise the sample cap, it holds an
    /// error met through a cap or budget stop, and gives it only where the
    /// count under the largest cap meets the same stop.
    #[non_exhaustive]
    Held {
        /// The error, as `decode_with` gives it.
        error: Error,
    },
}

/// Checks, as doctests, that the struct variants of [`Waiting`] that carry a
/// [`LimitDetail`], and `HeaderIncomplete`, are `#[non_exhaustive]`.
///
/// A `match` outside the crate cannot name `Waiting::WorkLimit`'s fields
/// without `..`:
///
/// ```compile_fail,E0638
/// fn limit(why: rust_j2k::Waiting) -> Option<rust_j2k::LimitDetail> {
///     match why {
///         rust_j2k::Waiting::WorkLimit { limit } => Some(limit),
///         _ => None,
///     }
/// }
/// ```
///
/// A `match` outside the crate cannot name `Waiting::BoundSpent`'s fields
/// without `..`:
///
/// ```compile_fail,E0638
/// fn limit(why: rust_j2k::Waiting) -> Option<rust_j2k::LimitDetail> {
///     match why {
///         rust_j2k::Waiting::BoundSpent { limit } => Some(limit),
///         _ => None,
///     }
/// }
/// ```
///
/// A `match` outside the crate cannot name `Waiting::SampleLimit`'s fields
/// without `..`:
///
/// ```compile_fail,E0638
/// fn limit(why: rust_j2k::Waiting) -> Option<rust_j2k::LimitDetail> {
///     match why {
///         rust_j2k::Waiting::SampleLimit { limit } => Some(limit),
///         _ => None,
///     }
/// }
/// ```
///
/// A `match` outside the crate cannot name `Waiting::MissingTiles`'s fields
/// without `..`:
///
/// ```compile_fail,E0638
/// fn limit(why: rust_j2k::Waiting) -> Option<rust_j2k::LimitDetail> {
///     match why {
///         rust_j2k::Waiting::MissingTiles { limit } => Some(limit),
///         _ => None,
///     }
/// }
/// ```
///
/// A `match` outside the crate cannot name `Waiting::Held`'s fields
/// without `..`:
///
/// ```compile_fail,E0638
/// fn error(why: rust_j2k::Waiting) -> Option<rust_j2k::Error> {
///     match why {
///         rust_j2k::Waiting::Held { error } => Some(error),
///         _ => None,
///     }
/// }
/// ```
///
/// A `match` outside the crate cannot name `Waiting::HeaderIncomplete`
/// without `..`:
///
/// ```compile_fail,E0638
/// fn header(why: rust_j2k::Waiting) -> bool {
///     matches!(why, rust_j2k::Waiting::HeaderIncomplete {})
/// }
/// ```
#[cfg(doctest)]
pub struct WaitingVariantsAreNonExhaustive;

#[cfg(test)]
mod tests;
