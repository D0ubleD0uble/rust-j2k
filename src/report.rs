//! What a decode with [`DecodeOptions::strict`](crate::DecodeOptions::strict)
//! off found missing or skipped: the [`DecodeReport`] on
//! [`Image::report`](crate::Image::report).

use core::fmt;
use core::ops::Range;

use crate::error::count_of;

/// What a decode left out, and how far the data reached.
///
/// A strict decode (the default) returns an image only when nothing is
/// missing, so its report is always the complete one: no entries and a
/// [`complete_reduction`](Self::complete_reduction) of `Some(0)`. That is also
/// [`DecodeReport::default`]. With
/// [`strict`](crate::DecodeOptions::strict) off, the decode returns the image
/// it could make and says here what it left out.
///
/// ```
/// use rust_j2k::{DecodeOptions, decode_with, read_header};
///
/// # let bytes = include_bytes!(concat!(
/// #     env!("CARGO_MANIFEST_DIR"),
/// #     "/tests/fixtures/jpeg2000_regular_latlon.j2k"
/// # )).to_vec();
/// # /*
/// let bytes = std::fs::read("image.j2k")?;
/// # */
/// // Only the first part of the codestream has arrived.
/// let prefix = &bytes[..bytes.len() * 3 / 4];
/// let options = DecodeOptions::default().with_strict(false);
/// let image = decode_with(prefix, &options).expect("the main header is there");
/// let report = &image.report;
/// if !report.is_complete() {
///     for entry in &report.entries {
///         println!("{entry}");
///     }
///     // The finest level the data already holds in full, if any, and if a
///     // decode may ask for it.
///     let max = read_header(prefix).expect("the main header is there").max_reduction;
///     if let Some(reduction) = report.complete_reduction.filter(|&r| r <= max) {
///         let options = options.with_resolution_reduction(reduction);
///         let coarse = decode_with(prefix, &options).expect("decodes");
///         assert!(coarse.report.is_complete());
///     }
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DecodeReport {
    /// What was missing, skipped or irregular, in the order the decoder met
    /// them. Empty when the codestream was whole. Under a
    /// [`region`](crate::DecodeOptions::region) of a window or a tile, only
    /// the tiles the decode reads are reported, and a run of missing tiles is split into the runs of it
    /// the decode reads. Under a window or
    /// [`components`](crate::DecodeOptions::components), only the packets
    /// the returned samples need are reported missing (see
    /// [`ReportEntry::MissingPackets`]).
    ///
    /// The list is bounded by the input: at most five entries per tile-part
    /// the codestream carries, plus two, and under a window one more per row
    /// of missing tiles it reads. A run of missing tiles is one
    /// [`ReportEntry::MissingTiles`] entry, however many tiles it spans, or
    /// under a window one per row of tiles it reads.
    pub entries: Vec<ReportEntry>,
    /// The smallest [`resolution_reduction`](crate::DecodeOptions::resolution_reduction)
    /// at which every tile has every packet: a decode at this reduction, or
    /// any larger one the file allows, gives the same samples as a decode of
    /// the whole codestream. Under a window or a tile
    /// ([`region`](crate::DecodeOptions::region)) or
    /// [`components`](crate::DecodeOptions::components), only the packets the
    /// same decode returns samples from count: those of the tiles it reads,
    /// the components it reconstructs, and the code-blocks the window's
    /// samples depend on at that reduction. Under a
    /// [`max_quality_layers`](crate::DecodeOptions::max_quality_layers) cap,
    /// only the packets of the layers it keeps count, and the decode compared
    /// against has the same cap. It is counted over all of the data, whatever
    /// reduction this decode used, so one cheap decode at a coarse level says
    /// which finer level the data can already give. It can be larger than
    /// [`Header::max_reduction`](crate::Header::max_reduction), the largest
    /// reduction a decode may ask for.
    ///
    /// `None` when no reduction is complete: even the coarsest resolution has
    /// a packet missing, a tile is missing, or a tile has bytes left over (see
    /// [`ReportEntry::LeftoverBytes`]).
    pub complete_reduction: Option<u8>,
    /// The reduction the decode used, which [`Self::is_complete`] compares
    /// against.
    reduction: u8,
}

impl Default for DecodeReport {
    /// The report of a whole codestream: no entries, complete at reduction 0.
    fn default() -> Self {
        DecodeReport {
            entries: Vec::new(),
            complete_reduction: Some(0),
            reduction: 0,
        }
    }
}

impl DecodeReport {
    /// A report of `entries`, complete at `complete_reduction`, for a decode
    /// at `reduction`. Nothing missing at any reduction is the default report,
    /// whatever the reduction, so it compares equal to a strict decode's.
    pub(crate) fn new(
        entries: Vec<ReportEntry>,
        complete_reduction: Option<u8>,
        reduction: u8,
    ) -> Self {
        if entries.is_empty() && complete_reduction == Some(0) {
            return DecodeReport::default();
        }
        DecodeReport {
            entries,
            complete_reduction,
            reduction,
        }
    }

    /// Whether the samples are what the whole codestream gives at the
    /// reduction this decode used.
    ///
    /// That holds when [`complete_reduction`](Self::complete_reduction) is at
    /// most that reduction, no tile is missing and no tile has bytes left
    /// over. A missing `EOC` marker, a tile-part count that disagrees with the
    /// parts found ([`ReportEntry::TilePartCountMismatch`]), and packets
    /// missing only from the resolutions the reduction drops, or from the
    /// layers past the
    /// [`max_quality_layers`](crate::DecodeOptions::max_quality_layers) cap,
    /// leave it true.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.complete_reduction
            .is_some_and(|complete| complete <= self.reduction)
            && !self.entries.iter().any(|entry| {
                matches!(
                    entry,
                    ReportEntry::MissingTiles { .. } | ReportEntry::LeftoverBytes { .. }
                )
            })
    }
}

/// One thing a decode with [`strict`](crate::DecodeOptions::strict) off left
/// out or skipped, on [`DecodeReport::entries`].
///
/// The enum and each of its variants are `#[non_exhaustive]`: a later version
/// can add variants and fields, so match with a `_` arm and with
/// `{ field, .. }`, and [`MissingEoc`](Self::MissingEoc) as `MissingEoc { .. }`.
///
/// Tiles are numbered in raster order from 0, as the codestream's `Isot`
/// numbers them, and a tile's tile-parts from 0, as its `TPsot` does.
///
/// The [`Display`](fmt::Display) text is a diagnostic for a log, not a stable
/// format: do not parse it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReportEntry {
    /// No tile-part of these tiles was read: none is there, or the input
    /// ends inside the header of the first one, before its `SOD` marker is
    /// whole. When the input ends inside its header, a
    /// [`TruncatedTilePart`](Self::TruncatedTilePart) entry names the
    /// tile-part too, once its `SOT` is whole. These tiles' samples are 0
    /// in the output, after the DC level shift, as
    /// `opj_decompress -allow-partial` writes them: 0 for an unsigned
    /// component, not its mid-gray, and 0 for a signed one. A JP2 palette
    /// then maps them as any other index 0. A tile that holds no sample of
    /// any component (ISO B.3) needs no tile-part, and is not named here.
    #[non_exhaustive]
    MissingTiles {
        /// The tiles, a run of consecutive tile indices.
        tiles: Range<u32>,
    },
    /// Packets of this tile that the decode keeps were never read: the data
    /// ended first, or the `POC` volumes leave them out. Under a
    /// [`region`](crate::DecodeOptions::region) of a window or
    /// [`components`](crate::DecodeOptions::components), only the packets
    /// that hold a code-block the returned samples depend on count: those of
    /// the components reconstructed (with a color transform, all three of
    /// its components), and of the precincts that hold a code-block the
    /// window's samples need. A missing packet adds nothing to its
    /// code-blocks, so they decode from the layers that were read, as a
    /// codestream truncated after those layers would.
    ///
    /// A packet cut short keeps each code-block whose data is all there, and
    /// the rest of its code-blocks keep only their earlier layers. A packet
    /// whose header is cut adds nothing.
    #[non_exhaustive]
    MissingPackets {
        /// The tile.
        tile: u32,
        /// How many of the leading quality layers are whole, counted over
        /// the resolutions this decode keeps (under a window or
        /// components, over the packets the returned samples need), and no
        /// more than its
        /// [`max_quality_layers`](crate::DecodeOptions::max_quality_layers)
        /// cap.
        complete_layers: u16,
        /// The smallest reduction at which this tile has every packet, as
        /// [`DecodeReport::complete_reduction`] counts it, or `None` when even
        /// the coarsest resolution of this tile has a packet missing.
        complete_reduction: Option<u8>,
    },
    /// The input ends inside this tile-part: its `Psot` declares more bytes
    /// than remain, or it is 0 and the input ends inside the tile-part's
    /// header. The bytes that are there are read; of a header the input
    /// ends inside, none are.
    ///
    /// It is not given while the input ends inside the tile-part's 12-byte
    /// `SOT` segment, or at its start. The tile-part is not read as begun
    /// then, and the report is the one for the input without those bytes:
    /// no entry names them, and the tile has one tile-part fewer, which a
    /// [`TilePartCountMismatch`](Self::TilePartCountMismatch),
    /// [`MissingPackets`](Self::MissingPackets) or, when it was the tile's
    /// first one, [`MissingTiles`](Self::MissingTiles) entry shows where it
    /// is due. From the whole `SOT` on, this entry is given. (A `SOT` whose
    /// `Lsot` is not 10 is refused once the input holds `Lsot`.) While the input
    /// ends inside the header, none of the tile-part is read, so when it is
    /// the tile's first one the tile also has a
    /// [`MissingTiles`](Self::MissingTiles) entry.
    #[non_exhaustive]
    TruncatedTilePart {
        /// The tile.
        tile: u32,
        /// The tile-part, as its `TPsot` numbers it.
        tile_part: u8,
        /// The tile-part's length as its `Psot` declares it, from its `SOT`
        /// marker on, or `None` when `Psot` is 0 (the tile-part runs to the
        /// end of the codestream). When it is `Some`, it is more than
        /// `present`.
        declared: Option<u64>,
        /// The bytes of it the input holds, from its `SOT` marker on.
        present: u64,
        /// Whether the input ends inside the tile-part's header, before its
        /// `SOD` marker is whole. Always `true` when `declared` is `None`.
        header_cut: bool,
    },
    /// The tile's parts found differ from the count it is held to: the count
    /// its `SOT` markers state (`TNsot`), or one more when `corrected` is set.
    /// The tile decodes from the parts found; any packets they lack are
    /// reported as [`MissingPackets`](Self::MissingPackets).
    ///
    /// With [`IncrementalDecoder::refine`](crate::IncrementalDecoder::refine),
    /// the entry describes the bytes so far, so it can appear and go away as
    /// more arrive; `declared` does not change, and `corrected` is not taken
    /// back.
    #[non_exhaustive]
    TilePartCountMismatch {
        /// The tile.
        tile: u32,
        /// The count the tile's `SOT` markers state.
        declared: u16,
        /// The tile-parts found.
        found: u16,
        /// Whether OpenJPEG's `TPsot == TNsot` correction applies, so the
        /// tile is held to `declared + 1` parts. The correction is made once
        /// for the whole codestream: it raises every tile's count when the
        /// next part of the first tile to have all its declared parts has
        /// `TPsot` equal to its `TNsot`, so it can apply to a tile whose own
        /// count is right.
        corrected: bool,
    },
    /// Bytes of this tile were not read: every packet the tile's progression
    /// holds was read, and bytes were left after the last one.
    ///
    /// The tile's samples may be wrong: leftover bytes can mean the packets
    /// were misread. Two encoder bugs leave them in valid tiles. OpenJPEG's
    /// encoder writes duplicate packets under overlapping progression changes,
    /// which decode right, and a phantom packet under `-TP R` or `-TP C` with
    /// empty resolutions, which does not. So the tile counts as incomplete at
    /// every reduction.
    #[non_exhaustive]
    LeftoverBytes {
        /// The tile.
        tile: u32,
        /// The tile-part the leftover bytes start in.
        tile_part: u8,
        /// How many bytes were left.
        bytes: u64,
        /// Whether the bytes are packet headers packed in `PPT` or `PPM`
        /// markers rather than tile data.
        in_packed_headers: bool,
    },
    /// The codestream ends without its `EOC` marker. On its own this changes
    /// no sample.
    ///
    /// When the last tile-part has `Psot` 0, its data runs to two bytes before
    /// the end of the input, and those two bytes are taken for the `EOC`
    /// whatever they hold, as a strict decode and OpenJPEG take them. This
    /// entry is then given only when the input ends inside that tile-part's
    /// header and not in `FF D9`, or less than two bytes after the header. A
    /// cut inside its data shows as the packets the cut leaves out of what
    /// the decode reads; packets only in resolutions a reduction drops are
    /// not listed. When a tile-part's `Psot` runs past the end of the input,
    /// it is always given.
    #[non_exhaustive]
    MissingEoc,
}

impl fmt::Display for ReportEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReportEntry::MissingTiles { tiles } if tiles.len() == 1 => {
                write!(f, "tile {} is missing; its samples are 0", tiles.start)
            }
            ReportEntry::MissingTiles { tiles } => write!(
                f,
                "tiles {} {} {} are missing; their samples are 0",
                tiles.start,
                if tiles.len() == 2 { "and" } else { "to" },
                tiles.end.saturating_sub(1)
            ),
            ReportEntry::MissingPackets {
                tile,
                complete_layers,
                complete_reduction,
            } => {
                write!(
                    f,
                    "tile {tile} has packets missing; {} whole",
                    match complete_layers {
                        1 => "1 layer is".to_owned(),
                        n => format!("{n} layers are"),
                    }
                )?;
                match complete_reduction {
                    Some(r) => write!(f, ", and every packet is there at reduction {r}"),
                    None => write!(f, ", and no reduction has every packet"),
                }
            }
            ReportEntry::TruncatedTilePart {
                tile,
                tile_part,
                declared,
                present,
                header_cut,
            } => {
                let place = if *header_cut { " in its header" } else { "" };
                write!(f, "tile {tile} tile-part {tile_part} is cut short{place}: ")?;
                match declared {
                    Some(declared) => write!(f, "{present} of its {declared} bytes are there"),
                    None => write!(f, "{present} bytes of it are there, and its `Psot` is 0"),
                }
            }
            ReportEntry::TilePartCountMismatch {
                tile,
                declared,
                found,
                corrected,
            } => {
                write!(
                    f,
                    "tile {tile} declares {}",
                    count_of(declared, "tile-part", "tile-parts")
                )?;
                if *corrected {
                    let raised = u32::from(*declared) + 1;
                    write!(f, ", {raised} with the `TPsot == TNsot` correction,")?;
                }
                let were = if *found == 1 { "was" } else { "were" };
                write!(f, " and {found} {were} found")
            }
            ReportEntry::LeftoverBytes {
                tile,
                tile_part,
                bytes,
                in_packed_headers,
            } => {
                let place = if *in_packed_headers {
                    "packed packet header"
                } else {
                    "tile data"
                };
                write!(
                    f,
                    "tile {tile} has {} of {place} left from tile-part {tile_part} on, not \
                     read; its samples may be wrong",
                    count_of(bytes, "byte", "bytes")
                )
            }
            ReportEntry::MissingEoc => write!(f, "the codestream ends without its `EOC` marker"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ReportEntry;

    /// The entries' text agrees in number with its counts.
    #[test]
    fn entry_text_counts_in_the_right_number() {
        for (entry, text) in [
            (
                ReportEntry::MissingTiles { tiles: 4..5 },
                "tile 4 is missing; its samples are 0",
            ),
            (
                ReportEntry::MissingTiles { tiles: 4..6 },
                "tiles 4 and 5 are missing; their samples are 0",
            ),
            (
                ReportEntry::MissingTiles { tiles: 4..9 },
                "tiles 4 to 8 are missing; their samples are 0",
            ),
            (
                ReportEntry::MissingPackets {
                    tile: 0,
                    complete_layers: 1,
                    complete_reduction: None,
                },
                "tile 0 has packets missing; 1 layer is whole, and no reduction has every packet",
            ),
            (
                ReportEntry::MissingPackets {
                    tile: 0,
                    complete_layers: 0,
                    complete_reduction: Some(2),
                },
                "tile 0 has packets missing; 0 layers are whole, and every packet is there at \
                 reduction 2",
            ),
            (
                ReportEntry::TilePartCountMismatch {
                    tile: 1,
                    declared: 1,
                    found: 2,
                    corrected: false,
                },
                "tile 1 declares 1 tile-part and 2 were found",
            ),
            (
                ReportEntry::TilePartCountMismatch {
                    tile: 1,
                    declared: 2,
                    found: 1,
                    corrected: true,
                },
                "tile 1 declares 2 tile-parts, 3 with the `TPsot == TNsot` correction, and 1 \
                 was found",
            ),
            (
                ReportEntry::LeftoverBytes {
                    tile: 0,
                    tile_part: 0,
                    bytes: 1,
                    in_packed_headers: false,
                },
                "tile 0 has 1 byte of tile data left from tile-part 0 on, not read; its samples \
                 may be wrong",
            ),
            (
                ReportEntry::LeftoverBytes {
                    tile: 0,
                    tile_part: 0,
                    bytes: 6,
                    in_packed_headers: true,
                },
                "tile 0 has 6 bytes of packed packet header left from tile-part 0 on, not read; \
                 its samples may be wrong",
            ),
        ] {
            assert_eq!(entry.to_string(), text);
        }
    }
}
