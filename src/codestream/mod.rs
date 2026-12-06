//! Stage 1 — codestream parsing (ISO/IEC 15444-1 Annex A).
//!
//! Walks the marker segments of a raw J2K codestream: the main header
//! (SIZ / COD / QCD, plus optional COC / QCC / RGN / TLM / PLM / COM), then
//! the tile-parts (SOT, optional RGN / PLT / COM, SOD, data). Produces a
//! [`MainHeader`] of decode parameters and the byte ranges of each tile's
//! packet data — everything the later stages need, with no interpretation of
//! the entropy-coded bytes yet.
//!
//! The main header is located before it is judged: [`walk_main_header`] finds
//! every marker segment without caring what the decoder supports, and
//! [`parse_main_header`] then interprets them. That split is what lets a
//! codestream be traversed past a feature we cannot decode, and is what makes
//! the reserved segment-less markers and unknown segments handleable at all.

mod fault;
pub mod markers;

use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;

use crate::error::count_of;
use crate::report::ReportEntry;
use crate::{Error, Result};
use markers::{
    Ccap15, Cod, Coding, ComponentParams, Cpf, PocVolume, Progression, Qcd, QuantStyle, Siz,
    SizComponent, TlmEntry, Transform, marker,
};

/// Parsed main-header decode parameters. COD/QCD carry the codestream-wide
/// defaults; [`components`](Self::components) carries each component's effective
/// parameters after any COC/QCC override and any RGN maxshift — the main
/// header's, replaced by the tile-part header's where one appears (A.6.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MainHeader {
    pub siz: Siz,
    pub cod: Cod,
    pub qcd: Qcd,
    /// Effective coding and quantization parameters per component, in SIZ order:
    /// COD/QCD's defaults with any COC/QCC override already applied. Every stage
    /// past the header reads these rather than [`cod`](Self::cod) or
    /// [`qcd`](Self::qcd), which hold the codestream-wide defaults.
    pub components: Vec<ComponentParams>,
    /// The progression volumes of any `POC` marker, in order; empty when the
    /// codestream carries none, in which case the packet order is [`cod`]'s
    /// single progression over every axis (A.6.6). A `POC` in a tile's first
    /// tile-part replaces this for its tile, the same way a tile COD replaces
    /// the coding style.
    ///
    /// [`cod`]: Self::cod
    pub poc: Vec<PocVolume>,
    /// `(Xcrg, Ycrg)` sub-pixel registration offsets per component, in SIZ
    /// order, from a `CRG` marker; empty when the codestream carries none
    /// (A.9.1). Informational: the offsets say how a display should register the
    /// components against one another, in units of `1/65536` of the reference-grid
    /// step, and do not change the decoded samples — so they are recorded for a
    /// caller to act on, not resampled here (OpenJPEG likewise reads past them).
    pub crg: Vec<(u16, u16)>,
    /// The `Ccap15` word of a `CAP` marker that signals Part 15 (HTJ2K);
    /// `None` when the codestream carries no `CAP`, or one that signals no
    /// Part 15 capability. It is read for MULTIHT, which is refused, and does
    /// not decide the block coder: each component's code-block style does.
    pub ccap15: Option<Ccap15>,
    /// The `CPF` marker, when the codestream carries one (ISO/IEC 15444-15
    /// A.6). Informational.
    pub cpf: Option<Cpf>,
}

impl MainHeader {
    /// A header whose components all take the COD/QCD defaults — the shape of
    /// every codestream that carries no COC and no QCC.
    pub fn new(siz: Siz, cod: Cod, qcd: Qcd) -> Self {
        let components = vec![
            ComponentParams {
                coding: cod.coding.clone(),
                quant: qcd.clone(),
                roi_shift: 0,
            };
            siz.components.len()
        ];
        MainHeader {
            siz,
            cod,
            qcd,
            components,
            poc: Vec::new(),
            crg: Vec::new(),
            ccap15: None,
            cpf: None,
        }
    }
}

#[cfg(test)]
impl MainHeader {
    /// A single-component header for unit tests: a `width` x `height` image at
    /// the origin in one tile, unit sub-sampling, LRCP, one layer, 64 x 64
    /// code-blocks, no precincts, and the given depth, wavelet and `qcd`.
    pub(crate) fn single_component(
        size: (u32, u32),
        depth: (u8, bool),
        wavelet: (u8, Transform),
        qcd: Qcd,
    ) -> Self {
        MainHeader::single_component_blocks(size, depth, wavelet, 6, qcd)
    }

    /// [`single_component`](Self::single_component) with code-blocks of
    /// `1 << block_exp` samples square; the stored exponent is `block_exp - 2`.
    pub(crate) fn single_component_blocks(
        (width, height): (u32, u32),
        (bit_depth, signed): (u8, bool),
        (decomposition_levels, transform): (u8, Transform),
        block_exp: u8,
        qcd: Qcd,
    ) -> Self {
        MainHeader::new(
            Siz {
                x_size: width,
                y_size: height,
                x_offset: 0,
                y_offset: 0,
                tile_width: width,
                tile_height: height,
                tile_x_offset: 0,
                tile_y_offset: 0,
                components: vec![SizComponent {
                    bit_depth,
                    signed,
                    x_sampling: 1,
                    y_sampling: 1,
                }],
            },
            Cod {
                progression: Progression::Lrcp,
                layers: 1,
                use_sop: false,
                use_eph: false,
                multiple_component_transform: false,
                coding: Coding {
                    decomposition_levels,
                    code_block_width: block_exp - 2,
                    code_block_height: block_exp - 2,
                    code_block_style: 0,
                    transform,
                    precinct_sizes: vec![],
                },
            },
            qcd,
        )
    }
}

/// One tile of the image: its index in the tile grid, the decode parameters in
/// force inside it, and its packet data.
///
/// A tile can be split across several tile-parts, interleaved with other tiles'
/// (A.4.2). They are gathered here: `data` is every one of this tile's
/// tile-parts' packet bytes, concatenated in `TPsot` order. Concatenation is
/// exact, not an approximation — a tile-part holds a whole number of packets
/// (B.9), so no packet straddles the seam — and it is what OpenJPEG does
/// (`opj_j2k_read_sod` appends each tile-part into the tile's buffer). It stays
/// borrowed for the overwhelmingly common single-part tile, and only copies when
/// there is more than one part to join.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tile<'a> {
    pub index: u32,
    /// This tile's own tile-part-header markers, as parsed. Resolve them against
    /// the main header with [`Codestream::tile_header`] to get the parameters the
    /// tile decodes under.
    ///
    /// They are *not* resolved into a whole header here, because a header is
    /// sized by the component count and there can be tens of thousands of tiles:
    /// materializing one per tile would cost `tiles × components` in memory and
    /// in time, which a header under 50 KB can drive into gigabytes and minutes.
    /// Instead, [`parse_tiles_with`] checks each tile's markers against a summary of
    /// the main header, in time proportional to the tile's own markers. At
    /// decode, a tile with no markers runs under the main header itself,
    /// borrowed; a tile with markers is resolved in full, in time and memory
    /// proportional to the component count, and the decode then spends at least
    /// that much on the tile's components anyway: it builds every
    /// component's geometry before it reads a packet. That holds with
    /// `strict` off too, where the decode goes on past a tile whose data runs
    /// out: a tile with no tile-part at all is never resolved, and every
    /// tile that is resolved builds its geometry. A tile-component holds at
    /// least one sample (SIZ refuses an empty one), so the copies cost at most
    /// `tiles × components`, no more than the image's samples (under a window
    /// or a tile, the samples of the tiles read, as only those are resolved).
    pub header: TileHeader,
    pub data: Cow<'a, [u8]>,
    /// Where each tile-part's data ends in [`data`](Self::data), in `TPsot`
    /// order, so a report can name the tile-part a byte offset falls in.
    pub part_ends: Vec<usize>,
    /// The tile's packed packet headers (`PPM` chunks or `PPT`), concatenated
    /// across its tile-parts. Read only when [`packed`](Self::packed) is set.
    pub packed_headers: Vec<u8>,
    /// Whether the tile's packet headers are packed: a `PPM` is in the main
    /// header or the tile carries a `PPT`. Tier-2 then reads every packet
    /// header from [`packed_headers`](Self::packed_headers), even when it is
    /// empty, and every packet body from [`data`](Self::data) (A.7.4,
    /// A.7.5). Otherwise the headers are inline with the bodies.
    pub packed: bool,
}

/// A parsed codestream: the main header plus every tile, in tile-index order.
///
/// A strict walk refuses a codestream that lacks a tile, so it holds them
/// all. With `strict` off a missing tile is left out of `tiles` and reported
/// in `entries`, with whatever else the walk found missing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Codestream<'a> {
    pub header: MainHeader,
    pub tiles: Vec<Tile<'a>>,
    /// What a walk with `strict` off found missing; always empty when strict.
    pub entries: Vec<ReportEntry>,
    /// Whether the walk of the tile-parts ended at an `EOC` after a
    /// tile-part whose `Psot` is not 0, so that an input that extends this
    /// one holds the same tile-parts. With `strict` off a walk that ends with
    /// the input, or at a tile-part whose `Psot` is 0, is not closed: more
    /// input can add tile-parts, or data to that last one.
    pub closed: bool,
}

impl Tile<'_> {
    /// The tile-part that byte `offset` of [`data`](Self::data) falls in, or
    /// the last one for an offset at or past the end.
    pub fn part_at(&self, offset: usize) -> u8 {
        let part = self.part_ends.partition_point(|&end| end <= offset);
        part.min(self.part_ends.len().saturating_sub(1)) as u8
    }
}

impl Codestream<'_> {
    /// The parameters tile `index` decodes under: the main header with that
    /// tile's tile-part-header markers resolved over it (A.6.1).
    ///
    /// Every stage past the codestream takes one of these, so nothing downstream
    /// has to know that a tile header exists — a tile is just a header, a
    /// rectangle, and some bytes. A tile with no tile-part-header markers of its
    /// own decodes under the main header itself, borrowed, not copied.
    pub fn tile_header(&self, index: usize) -> Result<Cow<'_, MainHeader>> {
        let tile = self
            .tiles
            .get(index)
            .ok_or_else(|| Error::inconsistent(format!("no tile {index}")))?;
        resolve_tile_header(&self.header, &tile.header, tile.index as usize)
    }
}

/// The bytes of tile data the codestream's packets are read from: every
/// tile's packet data and packed packet headers.
pub(crate) fn tile_bytes(cs: &Codestream<'_>) -> u64 {
    cs.tiles
        .iter()
        .map(|tile| (tile.data.len() + tile.packed_headers.len()) as u64)
        .fold(0, u64::saturating_add)
}

/// Parse a raw codestream (must start with SOC, end with EOC).
///
/// Rejects anything outside the decoded feature set, such as Part 2
/// extensions or unknown markers, with [`Error::Unsupported`]. A JP2 file is
/// unwrapped before it gets here (see `crate::jp2`).
///
/// [`Error::Unsupported`]: crate::Error::Unsupported
#[cfg(test)]
pub fn parse(bytes: &[u8]) -> Result<Codestream<'_>> {
    parse_tiles(bytes, parse_header(bytes)?)
}

/// A codestream's main header, parsed, with what the tile walk needs to carry
/// on from it. It reads nothing past the first `SOT` marker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedHeader {
    pub header: MainHeader,
    /// Offset of the first `SOT` marker, where the tile walk starts.
    sot_offset: usize,
    /// The main header's `PPM` packet headers, one chunk per tile-part,
    /// as where they are in the codestream ([`Ppm`]), not a copy.
    ppm: Ppm,
}

/// Parse a codestream's main header, from `SOC` up to the first `SOT` marker,
/// and stop there: no tile-part header or packet byte is read. `parse` is
/// this followed by `parse_tiles`.
pub fn parse_header(bytes: &[u8]) -> Result<ParsedHeader> {
    let (header, sot_offset, ppm) = parse_main_header(bytes)?;
    Ok(ParsedHeader {
        header,
        sot_offset,
        ppm,
    })
}

/// Walk the tile-parts of the codestream whose main header `parsed` holds, and
/// check every tile's header.
#[cfg(test)]
pub fn parse_tiles(bytes: &[u8], parsed: ParsedHeader) -> Result<Codestream<'_>> {
    parse_tiles_with(bytes, parsed, true)
}

/// `parse_tiles`, or with `strict` false, the walk that takes missing data
/// as missing rather than refusing it (see [`walk_tiles`]).
pub fn parse_tiles_with(
    bytes: &[u8],
    parsed: ParsedHeader,
    strict: bool,
) -> Result<Codestream<'_>> {
    split_tiles_checked(bytes, parsed, strict, true)
}

pub(crate) use fault::{KeptWalk, tile_parts_walk, tile_parts_walk_kept};
// Read only by the unit tests and the `__fuzz` hooks.
#[cfg(any(test, feature = "__fuzz"))]
pub(crate) use fault::{tile_parts_fault, tile_parts_fault_kept};

/// Check the header of a tile's first tile-part, `tile`, as the tile walk
/// reads it, so that a malformed tile-part header is a parse error rather
/// than a surprise partway through a decode, and the first fault in the
/// input is the one given. A header is sized by the component count and a
/// codestream can declare tens of thousands of tiles, so the tile's own
/// markers are checked against a summary of the main header instead of
/// resolving a header per tile. Only a tile found at fault is resolved in
/// full, so that the fault is reported in the full check's words. `index`
/// is the tile's index in the grid.
///
/// The tile's later tile-parts add only `POC` volumes, which the walk
/// counts as it reads them.
fn check_first_tile_part(
    main: &MainHeader,
    summary: &OnceCell<ComponentSummary>,
    tile: &TileHeader,
    index: usize,
) -> Result<()> {
    if tile_overrides_are_valid(main, summary, &tile.overrides) {
        return Ok(());
    }
    // The two checks agree, so the full one fails here. Were it ever to
    // pass, its verdict would stand.
    let full = check_tile_in_full(main, tile, index);
    debug_assert!(
        full.is_err(),
        "tile {index}: the quick check refused a valid tile"
    );
    full
}

/// Resolve a tile's header in full and check it: every invariant
/// [`resolve_tile_header`] holds it to, then the wavelet rule below. This is
/// what a valid tile header is; [`tile_overrides_are_valid`] decides the
/// same, but for the `POC` volumes, without resolving one.
fn check_tile_in_full(main: &MainHeader, tile: &TileHeader, index: usize) -> Result<()> {
    let resolved = resolve_tile_header(main, tile, index)?;

    // Every tile writes into one buffer per component, and that buffer's
    // arithmetic follows the component's wavelet: 5/3 reconstructs exact
    // integers, 9/7 reals. A tile-part COD may legally give a component a
    // different wavelet than the main header does, which would ask one buffer
    // to hold both. Nothing in Part 4 encodes that and no real encoder emits
    // it, so it is rejected rather than given a widened container.
    let pairs = resolved.components.iter().zip(&main.components);
    for (component, (in_tile, in_main)) in pairs.enumerate() {
        if in_tile.coding.transform != in_main.coding.transform {
            return Err(Error::unsupported(format!(
                "tile {index} codes component {component} with the {:?} wavelet where the \
                 main header uses {:?}; tiles that disagree on a component's wavelet are \
                 not decoded",
                in_tile.coding.transform, in_main.coding.transform,
            )));
        }
    }
    Ok(())
}

/// The main header's components, sorted by what a tile COD or QCD can fall
/// short of. Either marker lands on every component the tile does not name in
/// a COC or QCC, so checking it a component at a time would cost the
/// component count per tile; against this it costs the tile's own markers.
struct ComponentSummary {
    /// `(step entries, component)` for each component whose quantization is
    /// not derived, fewest entries first. The first a tile does not name is
    /// the tightest test of a tile COD's decomposition levels.
    by_steps: Vec<(usize, usize)>,
    /// `(decomposition levels, component)` for every component, most first.
    /// The first a tile does not name is the tightest test of a tile QCD's
    /// step entries.
    by_levels: Vec<(u8, usize)>,
    /// How many components use the 9/7 wavelet.
    irreversible: usize,
}

impl ComponentSummary {
    fn of(main: &MainHeader) -> Self {
        let mut by_steps: Vec<(usize, usize)> = main
            .components
            .iter()
            .enumerate()
            .filter(|(_, params)| params.quant.style != QuantStyle::ScalarDerived)
            .map(|(index, params)| (params.quant.steps.len(), index))
            .collect();
        by_steps.sort_unstable();
        let mut by_levels: Vec<(u8, usize)> = main
            .components
            .iter()
            .enumerate()
            .map(|(index, params)| (params.coding.decomposition_levels, index))
            .collect();
        by_levels.sort_unstable_by(|a, b| b.cmp(a));
        let irreversible = main
            .components
            .iter()
            .filter(|params| params.coding.transform == Transform::Irreversible97)
            .count();
        ComponentSummary {
            by_steps,
            by_levels,
            irreversible,
        }
    }
}

/// Whether `quant` can quantize a component of `levels` decomposition levels
/// under `transform`: the per-component half of [`validate_resolved`].
fn quant_fits(levels: u8, transform: Transform, quant: &Qcd) -> bool {
    let needed = 3 * usize::from(levels) + 1;
    (quant.style == QuantStyle::ScalarDerived || quant.steps.len() >= needed)
        && !(transform == Transform::Irreversible97 && quant.style == QuantStyle::None)
}

/// Whether [`check_tile_in_full`] accepts `tile` over `main`: its own
/// markers by [`tile_overrides_are_valid`], and its `POC` volumes. The walk
/// counts the volumes as each tile-part adds to them, so only the tests ask
/// this of a whole tile header.
#[cfg(test)]
fn tile_header_is_valid(
    main: &MainHeader,
    summary: &OnceCell<ComponentSummary>,
    tile: &TileHeader,
) -> bool {
    resolved_poc_len(main, tile) <= MAX_POC_VOLUMES
        && tile_overrides_are_valid(main, summary, &tile.overrides)
}

/// Whether [`check_tile_in_full`] accepts a tile whose first tile-part
/// carries `own` over `main`, leaving out its `POC` volumes, the one part of
/// the check that its later tile-parts can change. It is decided in time
/// proportional to the tile's own markers, not to the component count.
/// `main` must be a header [`parse_main_header`] accepted, so that the
/// components a tile leaves alone are valid already.
///
/// A component the tile names in a COC or QCC is resolved and checked on its
/// own. Every other one takes the tile COD's coding if there is one, else its
/// main-header coding, and likewise the tile QCD's quantization. So a tile COD
/// or QCD is checked once, against the extreme of the components it lands on:
/// the first entry of `summary` the tile does not name.
fn tile_overrides_are_valid(
    main: &MainHeader,
    summary: &OnceCell<ComponentSummary>,
    own: &Overrides,
) -> bool {
    if !own.codes_or_quantizes() {
        // RGN and POC change no invariant checked here.
        return true;
    }

    // `OverrideReader` refused a second COC or QCC for one component,
    // and `decode_coc`/`decode_qcc` bounded each index by the component count.
    let coc: HashMap<usize, &Coding> = own.coc.iter().map(|(i, c)| (*i, c)).collect();
    let qcc: HashMap<usize, &Qcd> = own.qcc.iter().map(|(i, q)| (*i, q)).collect();
    let named = || {
        coc.keys()
            .chain(qcc.keys().filter(|index| !coc.contains_key(index)))
            .copied()
    };
    let is_named = |index: usize| coc.contains_key(&index) || qcc.contains_key(&index);
    let in_main = |index: usize| &main.components[index];
    // The decomposition levels and wavelet component `index` takes in the tile,
    // and its quantization.
    let coding = |index: usize| match (coc.get(&index), &own.cod) {
        (Some(coding), _) => (coding.decomposition_levels, coding.transform),
        (None, Some(cod)) => (cod.coding.decomposition_levels, cod.coding.transform),
        (None, None) => {
            let coding = &in_main(index).coding;
            (coding.decomposition_levels, coding.transform)
        }
    };
    let quant = |index: usize| match (qcc.get(&index), &own.qcd) {
        (Some(quant), _) => *quant,
        (None, Some(qcd)) => qcd,
        (None, None) => &in_main(index).quant,
    };

    // The components the tile names, each on its own.
    for index in named() {
        let (levels, transform) = coding(index);
        if !quant_fits(levels, transform, quant(index))
            || transform != in_main(index).coding.transform
        {
            return false;
        }
    }

    // The rest, if any, against the summary.
    let total = main.components.len();
    if named().count() < total {
        let summary = summary.get_or_init(|| ComponentSummary::of(main));
        match (&own.cod, &own.qcd) {
            (None, None) => {}
            (Some(cod), qcd) => {
                // Each keeps its main-header wavelet, so none may differ from
                // the tile COD's.
                let differ = match cod.coding.transform {
                    Transform::Irreversible97 => total - summary.irreversible,
                    Transform::Reversible53 => summary.irreversible,
                };
                let differ_named = named()
                    .filter(|&index| in_main(index).coding.transform != cod.coding.transform)
                    .count();
                if differ != differ_named {
                    return false;
                }
                match qcd {
                    Some(qcd) => {
                        if !quant_fits(cod.coding.decomposition_levels, cod.coding.transform, qcd) {
                            return false;
                        }
                    }
                    // Their own quantization under the tile COD's levels. Each
                    // has the tile COD's wavelet (checked above) and passed the
                    // main header's checks under it, so the 9/7 rule holds.
                    None => {
                        let needed = 3 * usize::from(cod.coding.decomposition_levels) + 1;
                        let fewest = summary.by_steps.iter().find(|&&(_, i)| !is_named(i));
                        if fewest.is_some_and(|&(steps, _)| steps < needed) {
                            return false;
                        }
                    }
                }
            }
            // Their own coding under the tile QCD.
            (None, Some(qcd)) => {
                if qcd.style != QuantStyle::ScalarDerived {
                    let most = summary.by_levels.iter().find(|&&(_, i)| !is_named(i));
                    if most
                        .is_some_and(|&(levels, _)| qcd.steps.len() < 3 * usize::from(levels) + 1)
                    {
                        return false;
                    }
                }
                if qcd.style == QuantStyle::None {
                    let irreversible_named = named()
                        .filter(|&index| {
                            in_main(index).coding.transform == Transform::Irreversible97
                        })
                        .count();
                    if summary.irreversible != irreversible_named {
                        return false;
                    }
                }
            }
        }
    }

    // The color transform, over the first three components (skipped on an
    // image of fewer, see `mct::applies`).
    let cod = own.cod.as_ref().unwrap_or(&main.cod);
    if crate::mct::applies(cod.multiple_component_transform, main.siz.components.len()) {
        if crate::mct::check_geometry(&main.siz.components).is_err() {
            return false;
        }
        let first = coding(0).1;
        if (1..3).any(|index| coding(index).1 != first) {
            return false;
        }
    }
    true
}

/// [`parse_tiles_with`] (strict) without resolving every tile's header, for a caller that
/// reads one tile and resolves just that one with [`Codestream::tile_header`].
/// Resolving them all costs `tiles × components`.
pub(crate) fn split_tiles(bytes: &[u8], parsed: ParsedHeader) -> Result<Codestream<'_>> {
    split_tiles_with(bytes, parsed, true)
}

/// Visit the first tile-part of each tile in `bytes`, in codestream order:
/// `visit` gets the tile's index and the tile-part, which
/// [`first_part_at`] finds again by its [`offset`](FirstPart::offset) and
/// whose [`header`](FirstPart::header) it may read, and stops the walk by
/// returning [`ControlFlow::Break`].
///
/// The walk follows the `SOT` chain by `Psot` and reads only the `SOT`
/// markers, and the header markers of a tile-part whose header `visit`
/// reads, within its `Psot`. The tile-parts' extents do not overlap, so a
/// walk reads each byte of `bytes` at most once. It stops where the chain
/// does not go on: at an `EOC`, a `Psot` of 0, a fault, or the end of
/// `bytes`. A tile that has two first tile-parts, which the tile walk
/// refuses, is visited twice.
pub(crate) fn visit_first_parts<'m>(
    bytes: &[u8],
    parsed: &'m ParsedHeader,
    visit: impl FnMut(u32, FirstPart<'_, 'm>) -> ControlFlow<()>,
) {
    FirstParts::new(parsed).visit(bytes, parsed, visit);
}

/// A walk of [`visit_first_parts`] that can go on from where it stopped,
/// in the same bytes or, after [`resume`](Self::resume), in more of them.
pub(crate) struct FirstParts {
    /// Where the next `SOT` is, or `None` once the chain has ended.
    next: Option<usize>,
    /// Where the chain ended for want of bytes: at a `SOT` that would run
    /// past the end of the input, which more input may complete.
    cut: Option<usize>,
}

impl FirstParts {
    /// A walk from the first `SOT` after `parsed`'s main header.
    pub(crate) fn new(parsed: &ParsedHeader) -> Self {
        FirstParts {
            next: Some(parsed.sot_offset),
            cut: None,
        }
    }

    /// Let the walk go on from where the chain ended for want of bytes,
    /// for input that extends the input it has walked. It then visits the
    /// tile-parts that a walk of the longer input from the start visits
    /// after those this walk has visited.
    pub(crate) fn resume(&mut self) {
        if let Some(at) = self.cut.take() {
            self.next = Some(at);
        }
    }

    /// Go on with the walk as [`visit_first_parts`] does, from the tile-part
    /// after the one `visit` last stopped at, and not at all once the chain
    /// has ended. `parsed` is the header [`new`](Self::new) took.
    pub(crate) fn visit<'m>(
        &mut self,
        bytes: &[u8],
        parsed: &'m ParsedHeader,
        mut visit: impl FnMut(u32, FirstPart<'_, 'm>) -> ControlFlow<()>,
    ) {
        while let Some(offset) = self.next {
            let Some((sot, pos)) = sot_at(bytes, offset) else {
                self.next = None;
                self.cut = offset
                    .checked_add(12)
                    .filter(|&end| end > bytes.len())
                    .map(|_| offset);
                return;
            };
            self.next = offset
                .checked_add(sot.psot as usize)
                .filter(|_| sot.psot != 0);
            if sot.tile_part_index == 0 {
                let part = FirstPart::new(bytes, &parsed.header, offset, &sot, pos);
                if visit(u32::from(sot.tile_index), part).is_break() {
                    return;
                }
            }
        }
    }
}

/// The first tile-part that [`visit_first_parts`] found at `offset` of
/// `bytes`, or `None` if no first tile-part's `SOT` starts there. It reads
/// that `SOT` alone.
pub(crate) fn first_part_at<'b, 'm>(
    bytes: &'b [u8],
    parsed: &'m ParsedHeader,
    offset: usize,
) -> Option<FirstPart<'b, 'm>> {
    let (sot, pos) = sot_at(bytes, offset).filter(|(sot, _)| sot.tile_part_index == 0)?;
    Some(FirstPart::new(bytes, &parsed.header, offset, &sot, pos))
}

/// Refuse the `SOT` marker segment at `offset` once the input holds its
/// `Lsot`, if that is not 10: [`decode_sot`] refuses any other length,
/// whatever the bytes after it hold, so more input cannot change the error.
/// This gives the error it gives for the whole segment: a length below 2,
/// a body too short for the fields, or bytes left after them.
fn check_sot_length(bytes: &[u8], offset: usize) -> Result<()> {
    if read_u16(bytes, offset) != Some(marker::SOT) {
        return Ok(());
    }
    match offset.checked_add(2).and_then(|at| read_u16(bytes, at)) {
        None | Some(10) => Ok(()),
        Some(0 | 1) => Err(Error::marker("marker segment length below 2")),
        Some(2..=9) => Err(Error::marker("truncated marker segment")),
        Some(lsot) => Err(Error::marker(format!(
            "`SOT` segment has {} unexpected trailing {}",
            lsot - 10,
            if lsot == 11 { "byte" } else { "bytes" }
        ))),
    }
}

/// The `SOT` marker segment at `offset` of `bytes`, and where it ends, or
/// `None` if none is there or it is at fault. It reads the fixed layout
/// [`decode_sot`] admits, `Lsot` 10, directly: the walk reads a `SOT` for
/// each tile-part, and a file may hold millions.
fn sot_at(bytes: &[u8], offset: usize) -> Option<(Sot, usize)> {
    #[cfg(test)]
    tests::SOT_READS.with(|reads| reads.set(reads.get() + 1));
    let end = offset.checked_add(12)?;
    let &[0xFF, 0x90, 0, 10, i0, i1, p0, p1, p2, p3, tpsot, tnsot] = bytes.get(offset..end)? else {
        return None;
    };
    let sot = Sot {
        tile_index: u16::from_be_bytes([i0, i1]),
        psot: u32::from_be_bytes([p0, p1, p2, p3]),
        tile_part_index: tpsot,
        num_tile_parts: tnsot,
    };
    Some((sot, end))
}

/// A tile's first tile-part, as [`visit_first_parts`] finds it.
#[derive(Clone, Copy)]
pub(crate) struct FirstPart<'b, 'm> {
    /// The input up to the tile-part's end, or `None` if its `Psot` is
    /// shorter than its `SOT`.
    part: Option<&'b [u8]>,
    /// Where its `SOT` starts.
    offset: usize,
    /// Where its header markers start.
    pos: usize,
    main: &'m MainHeader,
    tile: u16,
    psot: u32,
}

impl<'b, 'm> FirstPart<'b, 'm> {
    /// The tile-part of `bytes` whose `SOT`, `sot`, starts at `offset` and
    /// ends at `pos`.
    fn new(bytes: &'b [u8], main: &'m MainHeader, offset: usize, sot: &Sot, pos: usize) -> Self {
        // A tile-part cut short ends with the input, as the tile walk reads
        // it with `strict` off.
        let end = part_end(bytes.len(), offset, sot.psot);
        FirstPart {
            part: bytes.get(..end).filter(|_| pos <= end),
            offset,
            pos,
            main,
            tile: sot.tile_index,
            psot: sot.psot,
        }
    }

    /// Where the tile-part's `SOT` starts in the input.
    pub(crate) fn offset(&self) -> usize {
        self.offset
    }

    /// Whether the input holds all of the tile-part, up to the end its
    /// `Psot` gives, so that [`may_set_coding`](Self::may_set_coding) and
    /// [`header`](Self::header) give the same in any input that extends
    /// it. A tile-part with a `Psot` of 0 runs to the end of the input, so
    /// it is never whole.
    pub(crate) fn is_whole(&self) -> bool {
        self.psot != 0
            && self
                .part
                .is_none_or(|part| part.len() == self.offset.saturating_add(self.psot as usize))
    }

    /// Whether the tile-part's header may carry a `COD` or `COC`, so that
    /// the tile's coding may differ from the main header's: false only when
    /// its marker segments run to its `SOD` without one. It steps over each
    /// segment by its length and reads nothing else, so its cost is linear
    /// in the header's bytes. It is true for a header it cannot step
    /// through, which [`header`](Self::header) then reads.
    pub(crate) fn may_set_coding(&self) -> bool {
        let Some(part) = self.part else {
            return true;
        };
        let mut at = self.pos;
        loop {
            match read_u16(part, at) {
                Some(marker::SOD) => return false,
                Some(marker::COD | marker::COC) | None => return true,
                // A code that is no marker, or a marker with no segment, has
                // no length to step by, and the tile-part header refuses each.
                Some(code) if !marker::is_marker(code) || !marker::has_segment(code) => {
                    return true;
                }
                Some(_) => {}
            }
            let Some(length) = read_u16(part, at + 2).filter(|&length| length >= 2) else {
                return true;
            };
            at += 2 + usize::from(length);
        }
    }

    /// The tile's coding parameters, resolved over the main header from the
    /// tile-part's header markers as the tile walk resolves them: no tile
    /// data, no `PPM`, and nothing joined. A header that runs past the
    /// tile-part's `Psot` is at fault, as the tile walk has it.
    pub(crate) fn header(self) -> Result<Cow<'m, MainHeader>> {
        let Some(part) = self.part else {
            return Err(Error::codestream(format!(
                "tile {} tile-part 0 declares `Psot` {}, shorter than its `SOT`",
                self.tile, self.psot
            )));
        };
        let mut site = FaultSite::default();
        self.read(part, &mut site)
            .and_then(|(tile, _)| resolve_tile_header(self.main, &tile, usize::from(self.tile)))
    }

    /// Whether a fault [`header`](Self::header) finds may be the input cut
    /// short, which the tile walk with `strict` off reads as the end of the
    /// codestream ([`fault_may_be_cut`]). False for a header it reads
    /// without a fault where the tile walk reads the markers, and for a
    /// tile-part whole in the input. It reads the header's markers again.
    pub(crate) fn header_fault_may_be_cut(&self) -> bool {
        let Some(part) = self.part else {
            return false;
        };
        let mut site = FaultSite::default();
        self.read(part, &mut site).is_err() && fault_may_be_cut(part, self.offset, self.psot, site)
    }

    /// The tile-part's header, read from `part` as the tile walk reads it
    /// ([`read_part_header`]).
    fn read(&self, part: &[u8], site: &mut FaultSite) -> Result<(TileHeader, Option<Vec<u8>>)> {
        let sot = Sot {
            tile_index: self.tile,
            psot: self.psot,
            tile_part_index: 0,
            num_tile_parts: 0,
        };
        let mut cur = Cursor::at(part, self.pos);
        read_part_header(part, &mut cur, self.offset, &sot, self.main, site)
    }
}

/// [`split_tiles`], strict or not (see [`walk_tiles`]).
fn split_tiles_with(bytes: &[u8], parsed: ParsedHeader, strict: bool) -> Result<Codestream<'_>> {
    split_tiles_checked(bytes, parsed, strict, false)
}

/// [`split_tiles_with`], checking each tile's header as the walk reads it
/// where `check_headers` holds (see [`walk_tiles`]).
fn split_tiles_checked(
    bytes: &[u8],
    parsed: ParsedHeader,
    strict: bool,
    check_headers: bool,
) -> Result<Codestream<'_>> {
    let mut entries = Vec::new();
    let (tiles, closed) = walk_parsed(bytes, &parsed, strict, check_headers, &mut entries)?;
    Ok(Codestream {
        header: parsed.header,
        tiles,
        entries,
        closed,
    })
}

/// [`walk_tiles`] from `parsed`'s first `SOT`.
fn walk_parsed<'a>(
    bytes: &'a [u8],
    parsed: &ParsedHeader,
    strict: bool,
    check_headers: bool,
    entries: &mut Vec<ReportEntry>,
) -> Result<(Vec<Tile<'a>>, bool)> {
    // The tile-parts that start a tile, so the walk can reserve one record
    // for each: a hop along the `SOT` chain that reads the `SOT` markers only.
    let mut first_parts = 0usize;
    visit_first_parts(bytes, parsed, |_, _| {
        first_parts += 1;
        ControlFlow::Continue(())
    });
    walk_tiles(
        bytes,
        parsed.sot_offset,
        &parsed.header,
        &parsed.ppm,
        strict,
        check_headers,
        first_parts,
        entries,
    )
}

/// A tile-part header's own markers (A.4.2): the tile-level overrides of the
/// main header's coding parameters, and any progression volumes. Only the
/// *first* tile-part of a tile may carry the overrides, so one per tile is
/// enough however many parts the tile is split into. (A later tile-part that
/// restates a value already in force is accepted and dropped; see
/// [`check_restatement`].)
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TileHeader {
    overrides: Overrides,
    /// A tile-part `POC`'s progression volumes; empty when the tile carries none,
    /// in which case the main header's `POC` (or its single COD order) governs.
    poc: Vec<PocVolume>,
    /// Whether the tile's first tile-part carries a `POC`. Only then do the
    /// tile's volumes replace the main header's (see `resolve_tile_header`).
    poc_in_first_part: bool,
}

/// The COD, QCD, COC, QCC and RGN markers of one header, main or tile-part:
/// a COD/QCD default and the per-component overrides that layer over it.
///
/// The per-component overrides are **sparse**: only the components a marker
/// actually names. Almost every tile carries none at all, and a dense vector per
/// tile would cost `tiles × components` for nothing.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Overrides {
    cod: Option<Cod>,
    qcd: Option<Qcd>,
    coc: Vec<(usize, Coding)>,
    qcc: Vec<(usize, Qcd)>,
    rgn: Vec<(usize, u8)>,
}

impl Overrides {
    /// Whether the header carries a COD, QCD, COC or QCC. RGN is left out: it
    /// changes no coding or quantization parameter.
    fn codes_or_quantizes(&self) -> bool {
        self.cod.is_some() || self.qcd.is_some() || !self.coc.is_empty() || !self.qcc.is_empty()
    }

    /// Lay these markers over `components`, lowest precedence first: a COD or
    /// QCD lands on every component, then each COC, QCC and RGN on the one
    /// component it names, outranking the COD or QCD (A.6.1 to A.6.5).
    ///
    /// `decode_coc`, `decode_qcc` and `decode_rgn` bounded each index by the
    /// SIZ component count, and `components` holds one entry per SIZ
    /// component, so no index lands outside it.
    fn lay_over(&self, components: &mut [ComponentParams]) {
        if let Some(cod) = &self.cod {
            for params in components.iter_mut() {
                params.coding.clone_from(&cod.coding);
            }
        }
        if let Some(qcd) = &self.qcd {
            for params in components.iter_mut() {
                params.quant.clone_from(qcd);
            }
        }
        for (index, coding) in &self.coc {
            components[*index].coding.clone_from(coding);
        }
        for (index, quant) in &self.qcc {
            components[*index].quant.clone_from(quant);
        }
        for (index, shift) in &self.rgn {
            components[*index].roi_shift = *shift;
        }
    }
}

/// Which header an [`OverrideReader`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Main,
    /// A tile-part header, and whether it is its tile's first tile-part.
    TilePart {
        first: bool,
    },
}

/// Reads the COD, QCD, COC, QCC and RGN markers of one header into
/// [`Overrides`], refusing a duplicate. The main header and every tile-part
/// header read them through this one routine, which is also where each
/// COD's and COC's block coder meets [`check_block_coder`].
///
/// A.6 allows one COD and one QCD per header, and one COC, QCC and RGN per
/// component per header. A second one is not a later-wins override; it is a
/// malformed header, and guessing which wins would decode an image the encoder
/// never described. OpenJPEG is silently last-wins here; rejecting is stricter,
/// and no conformant codestream carries two. Each header is tallied apart: a
/// tile-part marker over a main-header one for the same component is the legal
/// override, not a duplicate.
struct OverrideReader<'s> {
    siz: &'s Siz,
    place: Place,
    overrides: Overrides,
    /// The `(marker, component)` pairs met so far, so that a header naming
    /// every component is checked in time proportional to its markers.
    named: HashSet<(u16, usize)>,
    /// Whether the codestream's `CAP` says it holds no `RGN` (`Ccap15` bit
    /// 12 is 0), so that an `RGN` read here is refused.
    rgn_free: bool,
}

/// What an [`OverrideReader`] has read, without the `SIZ` it reads under,
/// so that a reading can stop and go on later.
#[derive(Default)]
struct OverrideState {
    overrides: Overrides,
    named: HashSet<(u16, usize)>,
    rgn_free: bool,
}

impl<'s> OverrideReader<'s> {
    fn new(siz: &'s Siz, place: Place) -> Self {
        Self::resume(siz, place, OverrideState::default())
    }

    /// A reader that goes on from `state`.
    fn resume(siz: &'s Siz, place: Place, state: OverrideState) -> Self {
        OverrideReader {
            siz,
            place,
            overrides: state.overrides,
            named: state.named,
            rgn_free: state.rgn_free,
        }
    }

    /// What this reader has read, for a reader to go on from.
    fn into_state(self) -> OverrideState {
        OverrideState {
            overrides: self.overrides,
            named: self.named,
            rgn_free: self.rgn_free,
        }
    }

    /// Hold this header to a `CAP` that says the codestream holds no `RGN`
    /// (ISO/IEC 15444-15 A.3.4): refuse an `RGN` already read, and any read
    /// later. The main header can carry its `CAP` after an `RGN`, so the
    /// check runs at both reads.
    fn forbid_rgn(&mut self) -> Result<()> {
        self.rgn_free = true;
        match self.overrides.rgn.first() {
            Some(&(index, _)) => Err(rgn_without_cap_bit(index)),
            None => Ok(()),
        }
    }

    /// Read marker `code` if it is a COD, QCD, COC, QCC or RGN, and say
    /// whether it was. `body` yields the marker's segment body. It is called
    /// only for one of those markers, so for any other the caller's cursor is
    /// left where it was.
    fn read<'b>(&mut self, code: u16, body: impl FnOnce() -> Result<Cursor<'b>>) -> Result<bool> {
        let suffix = match self.place {
            Place::Main => "",
            Place::TilePart { .. } => " in the tile-part header",
        };
        let duplicate =
            |name: &str| Error::codestream(format!("duplicate `{name}` marker{suffix}"));
        match code {
            marker::COD => {
                let seen = self.overrides.cod.is_some();
                // The main header refuses a second COD before reading it; a
                // tile-part header reads it first, so a malformed second COD
                // reports its own fault there.
                if seen && self.place == Place::Main {
                    return Err(duplicate("COD"));
                }
                let cod = decode_cod(body()?)?;
                check_block_coder(&cod.coding, "`COD`")?;
                if seen {
                    return Err(duplicate("COD"));
                }
                self.overrides.cod = Some(cod);
            }
            marker::QCD => {
                // In the same order as COD.
                let seen = self.overrides.qcd.is_some();
                if seen && self.place == Place::Main {
                    return Err(duplicate("QCD"));
                }
                let qcd = decode_quant(body()?, "`QCD`")?;
                if seen {
                    return Err(duplicate("QCD"));
                }
                self.overrides.qcd = Some(qcd);
            }
            marker::COC => {
                let (index, coding) = decode_coc(body()?, self.siz)?;
                check_block_coder(&coding, "`COC`")?;
                self.first_for(code, "COC", index, suffix)?;
                self.overrides.coc.push((index, coding));
            }
            marker::QCC => {
                let (index, quant) = decode_qcc(body()?, self.siz)?;
                self.first_for(code, "QCC", index, suffix)?;
                self.overrides.qcc.push((index, quant));
            }
            marker::RGN => {
                // A later tile-part's COD, COC, QCD and QCC are read for the
                // caller to hold to the values in force (`check_restatement`);
                // its RGN is refused here, as a malformed codestream rather
                // than an unsupported one.
                if self.place == (Place::TilePart { first: false }) {
                    return Err(Error::codestream(format!(
                        "marker {code:#06X} appears in a tile-part header other than the first; \
                         the coding-parameter overrides belong to the first tile-part of a tile"
                    )));
                }
                let (index, shift) = decode_rgn(body()?, self.siz)?;
                self.first_for(code, "RGN", index, suffix)?;
                if self.rgn_free {
                    return Err(rgn_without_cap_bit(index));
                }
                self.overrides.rgn.push((index, shift));
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Refuse a second `name` marker for component `index` in this header.
    fn first_for(&mut self, code: u16, name: &str, index: usize, suffix: &str) -> Result<()> {
        if self.named.insert((code, index)) {
            Ok(())
        } else {
            Err(Error::codestream(format!(
                "duplicate `{name}` marker for component {index}{suffix}"
            )))
        }
    }

    fn finish(self) -> Overrides {
        self.overrides
    }
}

/// The refusal of an `RGN` for component `index` in a codestream whose
/// `Ccap15` bit 12 says it holds none (ISO/IEC 15444-15 A.3.4).
fn rgn_without_cap_bit(index: usize) -> Error {
    Error::marker(format!(
        "`RGN` marker for component {index}, but `CAP` says the codestream has none \
         (`Ccap15` bit 12 is 0)"
    ))
}

/// What has been seen of one tile so far while the tile-parts are walked.
#[derive(Debug)]
struct TileParts<'a> {
    /// The tile's index in the grid (`Isot`).
    index: u16,
    /// Each tile-part's packet data, in `TPsot` order (which is the order they
    /// must appear in, enforced below).
    parts: Vec<&'a [u8]>,
    /// `TNsot` from whichever tile-part stated it, plus one once the
    /// `TPsot == TNsot` correction is on (see [`count_is_one_short`]); `None`
    /// while every part so far left it 0 ("not yet known", A.4.2).
    declared_parts: Option<u16>,
    /// The tile's own header, from its first tile-part.
    header: TileHeader,
    /// What a later tile-part may restate (see [`check_restatement`]), built
    /// the first time one does.
    restated: Option<Restated>,
    /// The tile's packed packet headers from any `PPT` markers, concatenated
    /// across its tile-parts in `TPsot` order (and within a tile-part in `Zppt`
    /// order). Empty when the tile carries none, in which case the packet headers
    /// are inline with the bodies (A.7.5).
    packed_headers: Vec<u8>,
}

/// Walk every tile-part from the first `SOT` to the closing `EOC` (A.4.2,
/// A.4.4) and gather them into one [`Tile`] per tile index.
///
/// Tile-parts of different tiles may interleave freely, so this accumulates by
/// `Isot` and joins each tile's parts at the end. Within one tile they must
/// arrive in `TPsot` order, and every tile of the grid must be present: a
/// codestream that skips one describes an image it does not carry, which is a
/// truncation, not a feature to decode around.
///
/// A `Psot` overrun, an out-of-range or out-of-order `TPsot`, a `TNsot` that
/// disagrees with the parts that arrive, a missing tile, or a missing `EOC` all
/// reject with [`Error::Codestream`].
///
/// With `strict` false, missing data is taken as missing and recorded in
/// `entries`, and only that: the input may end anywhere after the first
/// `SOT` (inside a tile-part, its header or the next `SOT`), with or without
/// an `EOC`; a tile with no tile-part is left out; and `TNsot` is advisory, so
/// a tile may carry fewer or more tile-parts than it declares. Every other
/// fault is refused as in a strict walk, including a `TPsot` out of order or
/// with a gap, since the packets after a gap cannot be placed.
///
/// With `check_headers`, each tile's header is checked as its first
/// tile-part is read ([`check_first_tile_part`]), and its `POC` volumes as
/// each later one adds to them, so the fault refused is the first in the
/// input, whatever the input holds after it.
///
/// It returns the tiles, and whether the walk closed: ended at an `EOC`
/// after a tile-part whose `Psot` is not 0 (see [`Codestream::closed`]).
#[allow(clippy::too_many_arguments)]
fn walk_tiles<'a>(
    bytes: &'a [u8],
    sot_offset: usize,
    main: &MainHeader,
    ppm: &Ppm,
    strict: bool,
    check_headers: bool,
    first_parts: usize,
    entries: &mut Vec<ReportEntry>,
) -> Result<(Vec<Tile<'a>>, bool)> {
    let tile_count = main.siz.num_tiles() as usize;
    // `PPM` (main header) supplies one packet-header chunk per tile-part in
    // codestream order; this counter walks them as the tile-parts are read.
    let mut ppm_seq = 0usize;
    let mut ppm_chunks = ppm.reader(bytes);
    // A tile's record is made when its first tile-part arrives, in `tiles`,
    // and `slots` maps each tile of the grid to its record there, or holds
    // `NO_RECORD` for a tile no tile-part has named. A codestream may declare
    // 65535 tiles and carry one, so a tile with no tile-part costs its two
    // bytes of `slots` and no record.
    const NO_RECORD: u16 = u16::MAX;
    let mut slots = vec![NO_RECORD; tile_count];
    // One record for each tile-part with `TPsot` 0 the walk will meet, as
    // `visit_first_parts` follows the same `SOT` chain. A tile whose first
    // part met has another `TPsot` gets a record too, but the walk refuses it
    // at once, so the regrowth then does not last.
    let mut tiles: Vec<TileParts<'a>> = Vec::with_capacity(first_parts.min(tile_count));
    // OpenJPEG's `TPsot == TNsot` correction (see `count_is_one_short`): looked
    // for once, when the first tile has all its declared parts, and from then
    // on added to every `TNsot`.
    let mut count_checked = false;
    let mut count_correction = 0u16;
    // Whether every main-header component codes and quantizes as the main
    // COD and QCD say, for `check_restatement`; worked out on first use.
    let uniform = OnceCell::new();
    // The main header's components sorted for `check_first_tile_part`,
    // worked out on first use.
    let summary = OnceCell::new();

    // Whether, with `strict` off, the walk ended where the input did, so a
    // `PPM` may carry chunks for tile-parts the input ends before.
    let mut ended_early = false;
    // Whether the walk ended at an `EOC` after a tile-part's declared end.
    let mut closed = false;
    let mut part_offset = sot_offset;
    loop {
        check_sot_length(bytes, part_offset)?;
        // Not strict: input that ends inside the `SOT` marker segment ends the
        // codestream there. `SOT` is always 12 bytes (Lsot = 10). Strict, the
        // read below refuses it, and only strict does.
        let sot_cut = bytes.len().saturating_sub(part_offset) < 12;
        if !strict && sot_cut {
            entries.push(ReportEntry::MissingEoc);
            ended_early = true;
            break;
        }
        let mut cur = Cursor::at(bytes, part_offset);
        let mut read_sot = || {
            // `parse_main_header` stopped on the first SOT and the loop below
            // only continues when it has just read one, so this is always
            // present.
            if cur.u16()? != marker::SOT {
                return Err(Error::codestream("tile-part does not start with `SOT`"));
            }
            decode_sot(segment(&mut cur)?)
        };
        let sot = read_sot().map_err(|error| error.strict_only_if(sot_cut))?;

        let index = usize::from(sot.tile_index);
        let slot = slots.get_mut(index).ok_or_else(|| {
            Error::codestream(format!(
                "tile-part names tile {index}, but the grid holds {tile_count} tiles"
            ))
        })?;
        if *slot == NO_RECORD {
            // The grid holds at most 65535 tiles (`validate_geometry`), so a
            // record's position is at most 65534 and this never fails. It
            // guards the slot should that cap change.
            *slot = u16::try_from(tiles.len())
                .ok()
                .filter(|&position| position != NO_RECORD)
                .ok_or_else(|| Error::codestream("more tiles than `Isot` can number"))?;
            tiles.push(TileParts {
                index: sot.tile_index,
                parts: Vec::new(),
                declared_parts: None,
                header: TileHeader::default(),
                restated: None,
                packed_headers: Vec::new(),
            });
        }
        let position = usize::from(*slot);
        let tile = &mut tiles[position];

        // A tile's parts are numbered from 0 and shall appear in order (A.4.2),
        // so TPsot is exactly how many of this tile's parts have already been
        // seen. That single equality catches a duplicate, a gap, and a
        // reordering at once.
        if usize::from(sot.tile_part_index) != tile.parts.len() {
            return Err(Error::codestream(format!(
                "tile {index} tile-part index is {}, but {} of its tile-parts have been read",
                sot.tile_part_index,
                tile.parts.len(),
            )));
        }
        // TNsot is 0 in a tile-part that does not yet know the count; any part
        // that does state one must agree with every other that does.
        if sot.num_tile_parts != 0 {
            let stated = u16::from(sot.num_tile_parts) + count_correction;
            // Not strict, the count is advisory: a part past it is read, and
            // the difference reported once the walk ends.
            if strict && u16::from(sot.tile_part_index) >= stated {
                return Err(Error::codestream(format!(
                    "tile {index} tile-part {} of a declared {}",
                    sot.tile_part_index,
                    stated_count(stated, count_correction),
                ))
                .strict_only());
            }
            match tile.declared_parts {
                Some(declared) if declared != stated => {
                    // Not strict, the counts the two `SOT`s state: the
                    // correction may rest on bytes past this tile-part, so
                    // a prefix that ends before them would give other
                    // counts. Every count stated so far was raised with it.
                    return Err(Error::codestream(two_counts_message(
                        index,
                        stated - count_correction,
                        declared - count_correction,
                        strict && count_correction != 0,
                    )));
                }
                _ => tile.declared_parts = Some(stated),
            }
        }

        let first_part = sot.tile_part_index == 0;
        let mut site = FaultSite::default();
        let read = read_part_header(bytes, &mut cur, part_offset, &sot, main, &mut site);
        let (tile_header, packed) = match read {
            Ok(read) => read,
            // Not strict, a tile-part the input ends inside may end inside
            // its header too. Then the codestream ends at this tile-part, and
            // none of it is read. A fault the input holds in full is
            // refused, as when strict.
            Err(_) if !strict && fault_may_be_cut(bytes, part_offset, sot.psot, site) => {
                // `declared` is `None` for a `Psot` 0 tile-part, which runs
                // to the end of the input. Its input may still end in an
                // `EOC`: a segment whose length runs past the end reads as a
                // cut. A nonzero `Psot` runs past the end of the input
                // (`fault_may_be_cut`), so it is more than `present`.
                entries.push(ReportEntry::TruncatedTilePart {
                    tile: u32::from(sot.tile_index),
                    tile_part: sot.tile_part_index,
                    declared: (sot.psot != 0).then(|| u64::from(sot.psot)),
                    present: (bytes.len() - part_offset) as u64,
                    header_cut: true,
                });
                if sot.psot != 0 || !bytes.ends_with(&marker::EOC.to_be_bytes()) {
                    entries.push(ReportEntry::MissingEoc);
                }
                ended_early = true;
                break;
            }
            // Strict, such a fault is refused, and only strict refuses it.
            Err(error) => {
                let cut = fault_may_be_cut(bytes, part_offset, sot.psot, site);
                return Err(error.strict_only_if(cut));
            }
        };
        if first_part {
            if check_headers {
                check_first_tile_part(main, &summary, &tile_header, index)?;
            }
            tile.header = tile_header;
        } else {
            // A later tile-part may restate the coding-style values already in
            // force, which changes nothing; one that differs is refused here.
            // Its POC volumes are legal and append to the tile's, so the
            // progression can be split across the tile's parts (A.6.6). Each
            // part's list is capped, so the accumulation across parts must be
            // re-checked.
            check_restatement(
                main,
                &uniform,
                &tile.header.overrides,
                &mut tile.restated,
                &tile_header,
                index,
            )?;
            check_poc_budget(tile.header.poc.len() + tile_header.poc.len())?;
            tile.header.poc.extend(tile_header.poc);
            // The volumes the tile resolves to, with the main header's where
            // its first tile-part has none, as `resolve_tile_header` counts
            // them.
            if check_headers {
                check_poc_budget(resolved_poc_len(main, &tile.header))?;
            }
        }
        // Packed packet headers append across the tile's parts in TPsot order
        // (which is arrival order, enforced above), matching the body order.
        // They come from `PPT` (this tile-part's own markers) or `PPM` (the main
        // header, one chunk per tile-part in codestream order). A.7.4 disallows
        // `PPT` once `PPM` is present, so a codestream carrying both is malformed.
        if ppm.is_empty() {
            tile.packed_headers.extend(packed.into_iter().flatten());
        } else {
            if packed.is_some() {
                return Err(both_packed_headers());
            }
            if ppm_seq >= ppm.len() {
                return Err(Error::codestream(
                    "`PPM` carries fewer packet-header chunks than the codestream has tile-parts",
                ));
            }
            ppm_seq += 1;
            ppm_chunks.next_into(&mut tile.packed_headers)?;
        }
        let data_start = cur.pos;

        // Psot counts from the SOT marker's first byte to the end of the
        // tile-part. Psot == 0 marks the *last* tile-part (A.4.2). Like
        // OpenJPEG, give it everything up to the last two bytes of the buffer,
        // the room for an EOC, without checking that those bytes are FF D9. A
        // stream with no EOC therefore loses its last two data bytes, as it
        // does in OpenJPEG, and fails later when the tile's packets run short.
        // Scanning for the first FF D9 instead would be unsound: bit stuffing
        // keeps packet data and headers clear of it, but an SOP segment's Nsop
        // counter is two raw bytes and can spell FF D9 (packet 65497, or a 0xFF
        // low byte abutting 0xD9), which would silently truncate a valid tile.
        // The asymmetry with the Psot != 0 arm (which ignores bytes after its
        // EOC) is therefore deliberate: with no declared length there is nothing
        // else to anchor to.
        let data_end = if sot.psot == 0 {
            match bytes.len().checked_sub(2).filter(|&end| end >= data_start) {
                Some(end) => end,
                // Not strict, the codestream ends within two bytes of the
                // header: the tile-part has no data, and its packets are
                // missing.
                None if !strict => data_start,
                None => {
                    return Err(Error::codestream(format!(
                        "tile {} tile-part {} has `Psot` 0 and fewer than two bytes after its \
                         header",
                        sot.tile_index, sot.tile_part_index
                    ))
                    .strict_only());
                }
            }
        } else {
            let end = match part_offset
                .checked_add(sot.psot as usize)
                .filter(|&end| end <= bytes.len())
            {
                Some(end) => end,
                // Not strict, a tile-part cut short is read as far as it goes,
                // and the codestream ends there. Its header is whole, and
                // its `Psot` runs past the end of the input.
                None if !strict => {
                    entries.push(ReportEntry::TruncatedTilePart {
                        tile: u32::from(sot.tile_index),
                        tile_part: sot.tile_part_index,
                        declared: Some(u64::from(sot.psot)),
                        present: (bytes.len() - part_offset) as u64,
                        header_cut: false,
                    });
                    bytes.len()
                }
                None => {
                    return Err(Error::codestream(format!(
                        "tile {} tile-part {} declares `Psot` {}, but only {} bytes are left in \
                         the codestream",
                        sot.tile_index,
                        sot.tile_part_index,
                        sot.psot,
                        bytes.len() - part_offset
                    ))
                    .strict_only());
                }
            };
            // `read_part_header` read the header within `end`.
            debug_assert!(data_start <= end);
            end
        };
        let tile = &mut tiles[position];
        tile.parts.push(&bytes[data_start..data_end]);

        // The first time a tile has every part it declares, look ahead for one
        // more part of it, as OpenJPEG does (`count_is_one_short`). If there is
        // one, every count is one short: raise each one stated so far, and
        // each one stated from here on.
        if !count_checked && tile.declared_parts == Some(u16::from(sot.tile_part_index) + 1) {
            count_checked = true;
            if sot.psot != 0 && count_is_one_short(bytes, data_end, sot.tile_index) {
                count_correction = 1;
                for tile in &mut tiles {
                    if let Some(declared) = &mut tile.declared_parts {
                        *declared += 1;
                    }
                }
            }
        }

        // A Psot = 0 tile-part is the last one: the walk ends there, whatever
        // the two bytes after its data are. They are taken for its `EOC`
        // unchecked, strict or not, as OpenJPEG takes them, so they are not
        // reported: a strict decode accepts them, and the report of a decode
        // with `strict` off is then empty. Only input that leaves no room for
        // them (fewer than two bytes after the header, which strict refuses
        // above) is reported as without an `EOC`. A cut in the tile-part's
        // data shows as the packets it leaves out of what the decode reads.
        if sot.psot == 0 {
            if !strict && data_end + 2 > bytes.len() {
                entries.push(ReportEntry::MissingEoc);
            }
            // The tile-part is the last one, so chunks of `PPM` left over
            // are not for tile-parts the input ends before.
            break;
        }
        // Not strict, a tile-part cut short ends the codestream.
        if data_end == bytes.len() && !strict {
            entries.push(ReportEntry::MissingEoc);
            ended_early = true;
            break;
        }

        // Another SOT continues the walk; EOC ends it. Anything else — or
        // nothing at all — means the tile-part chain does not close.
        match read_u16(bytes, data_end) {
            Some(marker::EOC) => {
                closed = true;
                break;
            }
            Some(marker::SOT) => part_offset = data_end,
            Some(other) => {
                return Err(Error::codestream(format!(
                    "expected `SOT` or `EOC` after a tile-part, found {other:#06X}"
                )));
            }
            // Not strict, the input may end after any tile-part.
            None if !strict => {
                entries.push(ReportEntry::MissingEoc);
                ended_early = true;
                break;
            }
            None => {
                return Err(Error::codestream("missing `EOC` after the tile-part").strict_only());
            }
        }
    }

    // Every PPM chunk maps to one tile-part; leftover chunks mean the main header
    // packed headers for tile-parts the codestream never carried. Not strict,
    // a codestream that ends early may not reach the last of them.
    if ppm_seq != ppm.len() && !(ended_early && ppm_seq < ppm.len()) {
        return Err(Error::codestream(format!(
            "`PPM` carries {} but the codestream has {}",
            count_of(ppm.len(), "packet-header chunk", "packet-header chunks"),
            count_of(ppm_seq, "tile-part", "tile-parts"),
        )));
    }

    // Not strict: the run of missing tiles being gathered, as (first, end).
    let mut missing: Option<(u32, u32)> = None;
    let empty = main.siz.empty_tiles();
    for (index, &slot) in slots.iter().enumerate() {
        // A record is made before its first tile-part is read, so one whose
        // part the input ended inside has no parts, and its tile is missing.
        let tile = (slot != NO_RECORD)
            .then(|| &tiles[usize::from(slot)])
            .filter(|tile| !tile.parts.is_empty());
        let Some(tile) = tile else {
            // A tile that holds no sample has nothing to carry, so it is
            // not missing, and it ends a run of tiles that are.
            if empty.holds_no_sample(index as u32) {
                if let Some((first, end)) = missing.take() {
                    entries.push(ReportEntry::MissingTiles { tiles: first..end });
                }
                continue;
            }
            if strict {
                return Err(Error::codestream(format!(
                    "the codestream carries no tile-part for tile {index}"
                ))
                .strict_only());
            }
            let index = index as u32;
            missing = Some(missing.map_or((index, index + 1), |(first, _)| (first, index + 1)));
            continue;
        };
        if let Some((first, end)) = missing.take() {
            entries.push(ReportEntry::MissingTiles { tiles: first..end });
        }
        if let Some(declared) = tile.declared_parts {
            if usize::from(declared) != tile.parts.len() {
                if strict {
                    return Err(Error::codestream(count_mismatch_message(
                        index,
                        declared,
                        count_correction,
                        tile.parts.len(),
                    ))
                    .strict_only());
                }
                // The count the `SOT`s state: every count held includes the
                // correction once it is on.
                entries.push(ReportEntry::TilePartCountMismatch {
                    tile: index as u32,
                    declared: declared - count_correction,
                    found: tile.parts.len() as u16,
                    corrected: count_correction != 0,
                });
            }
        }
    }
    if let Some((first, end)) = missing {
        entries.push(ReportEntry::MissingTiles { tiles: first..end });
    }
    drop(slots);

    // The records are in the order their tiles' first parts arrived; the
    // tiles go out in index order. Tiles mostly arrive in order, which the
    // sort finds in one pass. The output is reserved once, as a vector grown
    // by doubling would peak at half as much again while the records live.
    tiles.sort_unstable_by_key(|tile| tile.index);
    let mut found = Vec::with_capacity(tiles.iter().filter(|tile| !tile.parts.is_empty()).count());
    for tile in tiles {
        if tile.parts.is_empty() {
            continue;
        }
        // One part: borrow it. Several: join them, which is exact — a
        // tile-part holds a whole number of packets (B.9), so nothing
        // straddles the seam.
        let data = match <[&[u8]; 1]>::try_from(tile.parts.as_slice()) {
            Ok([only]) => Cow::Borrowed(only),
            Err(_) => Cow::Owned(tile.parts.concat()),
        };
        let part_ends = tile
            .parts
            .iter()
            .scan(0, |end, part| {
                *end += part.len();
                Some(*end)
            })
            .collect();
        found.push(Tile {
            index: u32::from(tile.index),
            header: tile.header,
            data,
            part_ends,
            // A `PPM` chunk may be empty (`Nppm` 0), so presence is the test:
            // A.7.4 disallows packet headers in the tile-part data once a
            // `PPM` is present. A `PPT` always holds a byte (`Lppt` 4 or more).
            packed: !ppm.is_empty() || !tile.packed_headers.is_empty(),
            packed_headers: tile.packed_headers,
        });
    }
    Ok((found, closed))
}

/// A tile's count of tile-parts, for an error that names the count a `SOT`
/// states. `held` is the count the walk holds the tile to: the stated count
/// plus `correction`, which is 1 once the `TPsot == TNsot` correction is on
/// (see [`count_is_one_short`]). When the correction applies the text says
/// so, as `ReportEntry::TilePartCountMismatch` does.
fn stated_count(held: u16, correction: u16) -> String {
    let stated = held - correction;
    let stated = count_of(stated, "tile-part", "tile-parts");
    if correction == 0 {
        stated
    } else {
        format!("{stated}, {held} with the `TPsot == TNsot` correction")
    }
}

/// The error for a tile that carries `carried` tile-parts against a count
/// of `held` (the stated count plus `correction`).
fn count_mismatch_message(index: usize, held: u16, correction: u16, carried: usize) -> String {
    let comma = if correction == 0 { "" } else { "," };
    format!(
        "tile {index} declares {}{comma} but carries {carried}",
        stated_count(held, correction)
    )
}

/// The error for a tile whose `SOT`s state two counts, `later` and `earlier`.
/// `corrected` adds that the correction holds the tile to one more of each,
/// which the text may say only when the whole input is in hand (`strict` on).
fn two_counts_message(index: usize, later: u16, earlier: u16, corrected: bool) -> String {
    let mut text = format!(
        "tile {index} declares {} in one `SOT` and {earlier} in another",
        count_of(later, "tile-part", "tile-parts")
    );
    if corrected {
        text.push_str(&format!(
            ", {} and {} with the `TPsot == TNsot` correction",
            u32::from(later) + 1,
            u32::from(earlier) + 1
        ));
    }
    text
}

/// Whether the tile-part chain from `from` holds another part of tile `tile`
/// whose `TPsot` equals its `TNsot`, so that every `TNsot` in the codestream
/// is one short of the parts it carries.
///
/// Some encoders (Adobe Photoshop's plug-in is one) number a tile's parts
/// 0 to N and declare N of them. OpenJPEG 2.5.0 corrects this on purpose
/// (`opj_j2k_need_nb_tile_parts_correction`, its issue 254: "Non conformant
/// codestream TPsot==TNsot"), and this copies its test. Once, when the first
/// tile has every part it declares, it walks the `SOT` chain onward, stepping
/// over other tiles' parts by `Psot`, to the next part of the same tile. If
/// that part has `TPsot == TNsot`, every tile's count is raised by one. The
/// walk gives up, finding nothing, at anything other than an `SOT`, at a
/// `Psot` below 14 (`0` included) on another tile's part, or at a `Psot` past
/// the end, as OpenJPEG's does.
///
/// The raised counts are held to the parts that arrive, as any count is, and
/// the parts are still read in `TPsot` order.
fn count_is_one_short(bytes: &[u8], from: usize, tile: u16) -> bool {
    let mut at = from;
    loop {
        // Anything but a whole `SOT` of the layout `decode_sot` admits ends
        // the look-ahead; the walk reaches the same bytes and refuses them
        // there.
        let Some((sot, _)) = sot_at(bytes, at) else {
            return false;
        };
        if sot.tile_index == tile {
            return sot.tile_part_index == sot.num_tile_parts;
        }
        if sot.psot < 14 {
            return false;
        }
        match at.checked_add(sot.psot as usize) {
            Some(next) if next <= bytes.len() => at = next,
            _ => return false,
        }
    }
}

/// Whether every main-header component codes and quantizes as the main COD and
/// QCD say, so that no main COC or QCC changes anything.
#[derive(Debug, Clone, Copy)]
struct Uniform {
    coding: bool,
    quant: bool,
}

impl Uniform {
    fn of(main: &MainHeader) -> Self {
        Uniform {
            coding: main.components.iter().all(|p| p.coding == main.cod.coding),
            quant: main.components.iter().all(|p| p.quant == main.qcd),
        }
    }
}

/// What [`check_restatement`] knows about one tile: where its own COC and QCC
/// markers are, by component, and the COD and QCD a later part has already
/// been found to restate.
#[derive(Debug, Default)]
struct Restated {
    coc: HashMap<usize, usize>,
    qcc: HashMap<usize, usize>,
    cod: Option<Cod>,
    qcd: Option<Qcd>,
}

/// Accept a later tile-part's COD, COC, QCD and QCC only when each restates
/// the value already in force for the tile; refuse one that differs.
///
/// A.4.2 puts these markers in a tile's first tile-part. Some encoders (BAP
/// Image Systems is one) repeat the main header's COD and QCD in every
/// tile-part. OpenJPEG 2.5.0 reads a COD or QCD in any tile-part header
/// (`J2K_STATE_TPH` in its marker table) and applies it to the whole tile; it
/// dropped its "one COD per tile" check on purpose so that files like these
/// decode (`opj_j2k_read_cod`, its issue 1043, a BAP bulk-scanner file).
///
/// Here a restatement must change nothing, in this decoder's reading or in
/// OpenJPEG's, and it is then dropped. OpenJPEG writes a COD over every
/// component of the tile, and a QCD likewise, so a COD is accepted only when
/// it equals the tile's COD in force and every component of the tile already
/// codes as it says, and a QCD the same way. A COC or QCC must equal what its
/// component already has. Anything else is refused: the tile's earlier parts
/// are read under one set of values and its later parts would name another,
/// and which one the encoder meant is not in the file.
///
/// The cost is bounded by the markers read: a tile's COC and QCC are indexed
/// once, a COD or QCD found to restate is remembered, and whether the main
/// header's components are uniform is worked out once per codestream.
fn check_restatement(
    main: &MainHeader,
    uniform: &OnceCell<Uniform>,
    own: &Overrides,
    restated: &mut Option<Restated>,
    later: &TileHeader,
    index: usize,
) -> Result<()> {
    let later = &later.overrides;
    if !later.codes_or_quantizes() {
        return Ok(());
    }
    let restated = restated.get_or_insert_with(|| Restated {
        coc: own
            .coc
            .iter()
            .enumerate()
            .map(|(at, (c, _))| (*c, at))
            .collect(),
        qcc: own
            .qcc
            .iter()
            .enumerate()
            .map(|(at, (c, _))| (*c, at))
            .collect(),
        ..Restated::default()
    });
    let differs = |what: String| {
        Error::codestream(format!(
            "a later tile-part of tile {index} carries a {what} that differs from the one \
             in force; the coding-parameter overrides belong to the first tile-part of a tile"
        ))
    };

    if let Some(cod) = &later.cod {
        if restated.cod.as_ref() != Some(cod) {
            let coding = &cod.coding;
            let same = cod == own.cod.as_ref().unwrap_or(&main.cod)
                && own.coc.iter().all(|(_, c)| c == coding)
                && (own.cod.is_some() || uniform.get_or_init(|| Uniform::of(main)).coding);
            if !same {
                return Err(differs("`COD`".into()));
            }
            restated.cod = Some(cod.clone());
        }
    }
    if let Some(qcd) = &later.qcd {
        if restated.qcd.as_ref() != Some(qcd) {
            let same = qcd == own.qcd.as_ref().unwrap_or(&main.qcd)
                && own.qcc.iter().all(|(_, q)| q == qcd)
                && (own.qcd.is_some() || uniform.get_or_init(|| Uniform::of(main)).quant);
            if !same {
                return Err(differs("`QCD`".into()));
            }
            restated.qcd = Some(qcd.clone());
        }
    }
    for (component, coding) in &later.coc {
        let same = match (restated.coc.get(component), &own.cod) {
            (Some(&at), _) => own.coc[at].1 == *coding,
            (None, Some(cod)) => cod.coding == *coding,
            (None, None) => main.components[*component].coding == *coding,
        };
        if !same {
            return Err(differs(format!("`COC` for component {component}")));
        }
    }
    for (component, quant) in &later.qcc {
        let same = match (restated.qcc.get(component), &own.qcd) {
            (Some(&at), _) => own.qcc[at].1 == *quant,
            (None, Some(qcd)) => qcd == quant,
            (None, None) => main.components[*component].quant == *quant,
        };
        if !same {
            return Err(differs(format!("`QCC` for component {component}")));
        }
    }
    Ok(())
}

/// Where a tile-part that starts at `offset` ends: `Psot` bytes on, or the
/// end of the input when `Psot` is 0 or runs past it.
pub(super) fn part_end(len: usize, offset: usize, psot: u32) -> usize {
    match psot {
        0 => len,
        psot => offset.saturating_add(psot as usize).min(len),
    }
}

/// Whether a fault in the header of the tile-part at `offset`, at `site`,
/// may be the input cut short, which a walk with `strict` off reads as the
/// end of the codestream. The tile-part must run to the end of the input
/// (its `Psot` is 0 or runs past it), and the input must end inside what
/// the error depends on: the marker segment it failed at, or, for a code
/// judged by the markers after it ([`reaches_sod`]), the chain of marker
/// segments from there. Otherwise every longer input fails at the same
/// marker with the same error, so it is refused now.
fn fault_may_be_cut(bytes: &[u8], offset: usize, psot: u32, site: FaultSite) -> bool {
    runs_to_the_end(bytes.len(), offset, psot)
        && if site.chain {
            header_chain(bytes, site.at, bytes.len()) == Chain::Ends
        } else {
            segment_runs_out(bytes, site.at)
        }
}

/// Whether the tile-part that starts at `offset` runs to the end of an
/// input of `len` bytes: its `Psot` is 0 or runs past it.
fn runs_to_the_end(len: usize, offset: usize, psot: u32) -> bool {
    psot == 0
        || offset
            .checked_add(psot as usize)
            .is_none_or(|end| end > len)
}

/// Whether the input ends inside the marker code at `at`, or inside the
/// length or body of its segment. A code that is no marker, or has no
/// segment, is judged on its two bytes.
fn segment_runs_out(bytes: &[u8], at: usize) -> bool {
    let Some(code) = read_u16(bytes, at) else {
        return true;
    };
    if !marker::is_marker(code) || !marker::has_segment(code) {
        return false;
    }
    match read_u16(bytes, at + 2) {
        Some(length) => at + 2 + usize::from(length) > bytes.len(),
        None => true,
    }
}

/// A codestream carrying `PPT` beside a `PPM`, which A.7.4 and A.7.5
/// disallow. The fault walk gives it too, so it is built in one place.
pub(super) fn both_packed_headers() -> Error {
    Error::codestream("a codestream carrying both `PPM` and `PPT` packed headers is malformed")
}

/// Read one tile-part header: the markers between its `SOT` segment and its
/// `SOD` (A.4.2). The cursor is left on the first byte of the packet data.
///
/// Only the *first* tile-part of a tile may carry the coding-parameter overrides
/// (COD/COC/QCD/QCC/RGN): they say how to read the tile's packets. A later
/// part's COD, COC, QCD and QCC are returned for the caller to hold to the
/// values in force ([`check_restatement`]); [`OverrideReader`] refuses a later
/// RGN, as a malformed codestream rather than an unsupported one.
///
/// `end` is where the tile-part ends, by its `Psot`, cut to the input.
/// The packed headers are those of its `PPT` markers, or `None` if it has
/// none.
fn read_tile_part_header(
    cur: &mut Cursor<'_>,
    end: usize,
    main: &MainHeader,
    first_part: bool,
) -> Result<(TileHeader, Option<Vec<u8>>)> {
    read_tile_part_header_at(cur, end, main, first_part, &mut FaultSite::default())
}

/// Read the header of the tile-part whose `SOT`, `sot`, starts at `offset`,
/// from `cur`, which is on the first byte after the `SOT`, as each tile
/// walk and [`FirstPart::header`] read it. Where the tile-part ends inside
/// the input, by its `Psot`, the header is read no further than that end: a
/// marker or segment that runs past it is refused at once as a `Psot`
/// shorter than its header, whatever its fields hold (A.4.2: `Psot` counts
/// the header). A code judged by the markers after it ([`reaches_sod`])
/// keeps its own refusal, which says they do not reach `SOD` within the
/// tile-part. Where `Psot` is 0 or runs past the input, the read goes on
/// to the end of the input, which a walk with `strict` off may read as a
/// cut ([`fault_may_be_cut`]).
fn read_part_header(
    bytes: &[u8],
    cur: &mut Cursor<'_>,
    offset: usize,
    sot: &Sot,
    main: &MainHeader,
    site: &mut FaultSite,
) -> Result<(TileHeader, Option<Vec<u8>>)> {
    let first_part = sot.tile_part_index == 0;
    let end = part_end(bytes.len(), offset, sot.psot);
    if runs_to_the_end(bytes.len(), offset, sot.psot) {
        return read_tile_part_header_at(cur, end, main, first_part, site);
    }
    if cur.pos > end {
        return Err(header_past_psot(sot, true));
    }
    let part = &bytes[..end];
    let mut within = Cursor::at(part, cur.pos);
    let read = read_tile_part_header_at(&mut within, end, main, first_part, site);
    cur.pos = within.pos;
    read.map_err(|error| {
        if !site.chain && segment_runs_out(part, site.at) {
            header_past_psot(sot, false)
        } else {
            error
        }
    })
}

/// The refusal of a tile-part whose `Psot` ends inside its `SOT`, when
/// `in_sot`, or inside the rest of its header.
fn header_past_psot(sot: &Sot, in_sot: bool) -> Error {
    let what = if in_sot { "`SOT`" } else { "header" };
    Error::codestream(format!(
        "tile {} tile-part {} declares `Psot` {}, shorter than its {what}",
        sot.tile_index, sot.tile_part_index, sot.psot
    ))
}

/// Where a tile-part header read failed, for [`fault_may_be_cut`].
#[derive(Debug, Clone, Copy, Default)]
struct FaultSite {
    /// The first byte of the marker the read failed at.
    at: usize,
    /// Whether the error for that marker depends on the markers after it
    /// ([`reaches_sod`]), not on its own bytes alone.
    chain: bool,
}

/// [`read_tile_part_header`], which on an error leaves in `site` where it
/// failed.
fn read_tile_part_header_at(
    cur: &mut Cursor<'_>,
    end: usize,
    main: &MainHeader,
    first_part: bool,
    site: &mut FaultSite,
) -> Result<(TileHeader, Option<Vec<u8>>)> {
    *site = FaultSite {
        at: cur.pos,
        chain: false,
    };
    let siz = &main.siz;
    let mut tile = TileHeader::default();
    let mut overrides = OverrideReader::new(siz, Place::TilePart { first: first_part });
    if main.ccap15.is_some_and(|c| !c.rgn()) {
        // Nothing is read yet, so this cannot fail.
        overrides.forbid_rgn()?;
    }
    // `PPT` packet headers for this tile-part, collected as `(Zppt, bytes)` and
    // concatenated in `Zppt` order below.
    let mut ppt: Vec<(u8, Vec<u8>)> = Vec::new();

    loop {
        site.at = cur.pos;
        let m = cur.u16()?;
        if overrides.read(m, || segment(cur))? {
            continue;
        }
        match m {
            marker::SOD => break,
            marker::COM => {
                segment(cur)?;
            }
            // Packet lengths (A.7.3): informational, so the structure is
            // validated and the lengths discarded — the packets are read from
            // the data itself, and decoding must not depend on the hint.
            marker::PLT => {
                decode_plt(segment(cur)?)?;
            }
            // A tile-part POC sets the progression for this tile, replacing the
            // main header's (see `resolve_tile_header`). Unlike the coding-style
            // overrides, it is legal in *any* tile-part, not just the first
            // (B.12.3, OpenJPEG's `J2K_STATE_TPH`), and volumes accumulate
            // across every one of the tile's parts — so a later tile-part may
            // carry one.
            marker::POC => {
                decode_poc(segment(cur)?, siz, &mut tile.poc)?;
            }
            // Packed packet headers (A.7.5): this tile-part's packet headers,
            // moved out of the bitstream into the marker. `Zppt` orders the
            // markers of one tile-part; the bytes after it are `Ippt`. Legal in
            // any tile-part (the headers span all of them). Collected here and
            // stitched into the tile's packed buffer by the caller; a decoder
            // that ignored them would read packet headers off the packet bodies
            // and decode garbage.
            marker::PPT => {
                let mut body = segment(cur)?;
                let zppt = body.u8()?;
                if ppt.iter().any(|&(z, _)| z == zppt) {
                    return Err(Error::codestream(format!(
                        "duplicate `PPT` index `Zppt` {zppt} in one tile-part header"
                    )));
                }
                // `Lppt` is at least 4: `Zppt` and one byte of `Ippt`, as
                // OpenJPEG's `opj_j2k_read_ppt` holds it.
                if body.remaining() == 0 {
                    return Err(Error::marker(format!(
                        "`PPT` with `Zppt` {zppt} carries no `Ippt` byte; `Lppt` must be at least 4"
                    )));
                }
                let ippt = body.take(body.remaining())?;
                ppt.push((zppt, ippt.to_vec()));
            }
            // These are legal markers, but not here (Table A.2): SIZ, TLM,
            // PLM, PPM and CRG are main-header-only, SOP and EPH delimit
            // packets after SOD, and SOC, SOT and EOC delimit the codestream
            // and its tile-parts. In a tile-part header they are a malformed
            // codestream, not a missing feature.
            marker::SIZ
            | marker::TLM
            | marker::PLM
            | marker::PPM
            | marker::CRG
            | marker::SOP
            | marker::EPH
            | marker::SOC
            | marker::SOT
            | marker::EOC => {
                return Err(Error::codestream(format!(
                    "marker {} is not permitted in a tile-part header",
                    marker::describe(m)
                )));
            }
            // CAP and CPF describe the whole codestream, so they belong in the
            // main header only (ISO/IEC 15444-1 A.5.2, ISO/IEC 15444-15 A.6);
            // OpenJPEG reads both there only. Here, like a misplaced TLM, they
            // are a malformed codestream.
            marker::CAP | marker::CPF => {
                return Err(Error::codestream(format!(
                    "{} is a main-header marker; it is not permitted in a tile-part header",
                    marker::describe(m)
                )));
            }
            // The rest map as in the main header (`parse_main_header`): a
            // Part 2 marker and an unrecognized one are valid syntax this
            // decoder does not read. The main header walks every segment
            // before it judges one; here a damaged length earlier in the
            // header can land in packet data, where `0xFF` and a byte below
            // `0x90` may follow each other legally. So a code is taken for a
            // marker only when the header's markers go on from it to `SOD`
            // within the tile-part, and is damage otherwise.
            code if marker::PART2.contains(&code) => {
                site.chain = true;
                if !reaches_sod(cur.buf, cur.pos - 2, end) {
                    return Err(lost_sync(code));
                }
                return Err(Error::unsupported(format!(
                    "{} is a JPEG 2000 Part 2 marker, outside the Part 1 subset",
                    marker::describe(code)
                )));
            }
            // A.1.3 says a decoder skips the reserved segment-less markers,
            // and the main header does. OpenJPEG 2.5.0 refuses one in a
            // tile-part header (it reads a length after it), so it is refused
            // here too: as valid syntax not decoded, not as damage.
            code if marker::RESERVED_NO_SEGMENT.contains(&code) => {
                site.chain = true;
                if !reaches_sod(cur.buf, cur.pos, end) {
                    return Err(lost_sync(code));
                }
                return Err(Error::unsupported(format!(
                    "reserved marker {code:#06X} in a tile-part header is not decoded"
                )));
            }
            code if marker::is_marker(code) => {
                site.chain = true;
                if !reaches_sod(cur.buf, cur.pos - 2, end) {
                    return Err(lost_sync(code));
                }
                return Err(Error::unsupported(format!(
                    "unrecognized marker {code:#06X} in a tile-part header"
                )));
            }
            // Not a marker at all: the header lost sync.
            other => {
                return Err(Error::codestream(format!(
                    "expected a marker in a tile-part header, found {other:#06X}"
                )));
            }
        }
    }
    // Stitch this tile-part's PPT markers into one buffer, ordered by Zppt.
    // `None` when it has none, which is not the same as `PPT`s with no bytes:
    // beside a `PPM`, any `PPT` is malformed.
    let packed = (!ppt.is_empty()).then(|| {
        ppt.sort_by_key(|&(z, _)| z);
        ppt.into_iter().flat_map(|(_, bytes)| bytes).collect()
    });
    tile.overrides = overrides.finish();
    // `parse_tiles` reads this flag from the first tile-part only; the
    // `first_part` test is defensive.
    tile.poc_in_first_part = first_part && !tile.poc.is_empty();
    Ok((tile, packed))
}

/// Whether the marker segments of a tile-part header, from the marker at
/// `at`, go on to a `SOD` that ends at or before `end`, stepping over each
/// segment by its length. A delimiter (`SOC`, `SOT`, `EOC`), a byte pair that
/// is no marker, a length below 2, or running past `end` breaks the chain.
/// One pass over the rest of the header, made only where it is refused.
fn reaches_sod(bytes: &[u8], at: usize, end: usize) -> bool {
    header_chain(bytes, at, end) == Chain::Sod
}

/// How the marker segments of a tile-part header end, for [`reaches_sod`]
/// and [`fault_may_be_cut`].
#[derive(Debug, PartialEq, Eq)]
enum Chain {
    /// At a `SOD` that ends at or before `end`.
    Sod,
    /// At a delimiter, a byte pair that is no marker, or a length below 2.
    Broken,
    /// At `end`, or in a marker or segment that runs past it.
    Ends,
}

/// The chain of marker segments from `at`, followed until it ends.
fn header_chain(bytes: &[u8], mut at: usize, end: usize) -> Chain {
    loop {
        if at.saturating_add(2) > end {
            return Chain::Ends;
        }
        let Some(code) = read_u16(bytes, at) else {
            return Chain::Ends;
        };
        match code {
            marker::SOD => return Chain::Sod,
            marker::SOC | marker::SOT | marker::EOC => return Chain::Broken,
            _ if !marker::is_marker(code) => return Chain::Broken,
            _ if !marker::has_segment(code) => at += 2,
            _ => match read_u16(bytes, at + 2) {
                Some(length) if length >= 2 => at += 2 + usize::from(length),
                Some(_) => return Chain::Broken,
                None => return Chain::Ends,
            },
        }
    }
}

/// A marker code in a tile-part header that the markers after it do not
/// carry on from to `SOD`: an earlier length was damaged, and the code is a
/// byte pair of the packet data, not a marker.
fn lost_sync(code: u16) -> Error {
    Error::codestream(format!(
        "{code:#06X} in a tile-part header is not followed by marker segments that reach \
         `SOD` within the tile-part"
    ))
}

/// Resolve one tile's effective parameters: the main header with the tile-part
/// header's markers laid over it, in the standard's precedence order (A.6.1).
///
/// For each component the winner is the first of
///
/// ```text
/// tile COC  >  tile COD  >  main COC  >  main COD
/// ```
///
/// and likewise QCC > QCD down the same two levels. The middle two are the trap:
/// a **tile COD outranks a main-header COC**. So it is not enough to lay the
/// tile's markers over the main header's resolved components — the main COC
/// would win a contest it lost, and the tile would decode on a pyramid no marker
/// described.
///
/// The ladder falls out instead: the main header's resolved components already
/// encode `main COC > main COD`, so a tile COD overwrites *every* component's
/// coding (beating any main COC), and a tile COC then overwrites the one
/// component it names (beating the tile COD). An RGN in a tile-part header
/// likewise *replaces* the main header's for that component (A.6.3).
///
/// A tile with no markers of its own decodes under the main header unchanged,
/// so that is returned borrowed: the main header already passed every check
/// below. Any other tile is a copy, sized by the component count.
fn resolve_tile_header<'m>(
    main: &'m MainHeader,
    tile: &TileHeader,
    index: usize,
) -> Result<Cow<'m, MainHeader>> {
    if *tile == TileHeader::default() {
        return Ok(Cow::Borrowed(main));
    }
    let mut header = main.clone();

    // A tile COD/QCD is the tile's new default: it displaces the main header's
    // COD/QCD *and* any main-header COC/QCC, so `lay_over` lands it on every
    // component, then lays the tile's own per-component markers over that.
    let overrides = &tile.overrides;
    if let Some(cod) = &overrides.cod {
        header.cod.clone_from(cod);
    }
    if let Some(qcd) = &overrides.qcd {
        header.qcd.clone_from(qcd);
    }
    overrides.lay_over(&mut header.components);

    // A tile-part POC *overrides* the main header's for this tile (A.6.6:
    // "Tile-part POC > Main POC > Tile-part COD > Main COD", the greater
    // overriding the lesser; B.12.3 likewise). A.6.6 also requires that POC to
    // be in the tile's first tile-part. So a tile whose first tile-part has a
    // POC walks only its own volumes, accumulated across its tile-parts in
    // order. OpenJPEG 2.5.0 instead seeds each tile from the main header, POC
    // included, and `opj_j2k_read_poc` appends the tile-part's volumes after
    // it, so a file carrying both decodes wrong there (docs/openjpeg-departures.md).
    //
    // A tile whose first POC is in a later tile-part breaks A.6.6. Its first
    // packets can only follow the main header's order, so it is read as
    // OpenJPEG reads it: the main volumes, then the tile's. A tile with no POC
    // keeps the main header's from `main.clone()` above.
    check_poc_budget(resolved_poc_len(main, tile))?;
    if tile.poc_in_first_part {
        header.poc.clone_from(&tile.poc);
    } else {
        header.poc.extend(tile.poc.iter().copied());
    }

    // The tile's resolved parameters must hold every invariant the main header's
    // do: a tile COD/QCD pair can break one the main header kept.
    validate_resolved(&header, Some(index))?;
    Ok(Cow::Owned(header))
}

/// SOT fields (A.4.2): the tile index, tile-part length, part index, and part
/// count. The packet-data extent is derived from `psot` by the caller.
struct Sot {
    tile_index: u16,
    psot: u32,
    tile_part_index: u8,
    num_tile_parts: u8,
}

/// Decode the SOT marker segment body (everything after `Lsot`): Isot, Psot,
/// TPsot, TNsot. `expect_consumed` enforces the fixed `Lsot == 10` layout.
fn decode_sot(mut b: Cursor<'_>) -> Result<Sot> {
    let tile_index = b.u16()?;
    let psot = b.u32()?;
    let tile_part_index = b.u8()?;
    let num_tile_parts = b.u8()?;
    b.expect_consumed("`SOT`")?;
    Ok(Sot {
        tile_index,
        psot,
        tile_part_index,
        num_tile_parts,
    })
}

/// Read a big-endian `u16` marker at `pos`, or `None` if it would run past the
/// end. Used to peek the marker that follows a tile-part without disturbing the
/// segment cursor.
fn read_u16(bytes: &[u8], pos: usize) -> Option<u16> {
    let hi = *bytes.get(pos)?;
    let lo = *bytes.get(pos + 1)?;
    Some(u16::from_be_bytes([hi, lo]))
}

/// One marker segment located by the structural walk: its code, its body
/// (empty for the segment-less markers), and where that body starts in the
/// input.
struct Segment<'a> {
    code: u16,
    body: &'a [u8],
    at: usize,
}

/// Upper bound on the marker segments a main header may carry.
///
/// A segment-less marker costs two input bytes but one `Segment` record, so a
/// run of them would grow the located-segment list several times faster than the
/// input it came from. The largest conformant header is far smaller than this:
/// `Csiz` tops out at 16384, and even a COC *and* a QCC per component is 32768
/// segments, so this bound cannot reject a real codestream.
const MAX_MAIN_HEADER_SEGMENTS: usize = 1 << 16;

/// What [`walk_main_header`] found.
struct Walk<'a> {
    /// The segments located, in codestream order.
    segments: Vec<Segment<'a>>,
    /// The offset of the `SOT` that ended the header, or the error that
    /// stopped the walk before it.
    end: Result<usize>,
    /// Where the walk stopped: the marker it could not read whole, where the
    /// input ends inside the header.
    stopped: usize,
}

/// Walk the main header's marker segments from `pos`, just after `SOC` or
/// after a segment an earlier walk located, to the first `SOT`, without
/// judging any of them (A.6). `located` is how many segments the walk has
/// located before `pos`.
///
/// This is deliberately subset-agnostic: it establishes *where every segment
/// is*, and leaves "can we decode this?" to the caller. Running the whole walk
/// before any segment is interpreted is what lets a codestream carrying an
/// out-of-subset feature still be traversed end to end — which is the only way
/// a marker sitting *after* the offending one gets exercised at all.
///
/// Two shapes a naive walker gets wrong, both present in the corpus:
///
/// - the reserved range `0xFF30..=0xFF3F` carries **no** length field; reading
///   one consumes the bytes that follow (`p0_02` has `0xFF30` after its `COM`);
/// - a marker this decoder does not recognize still has a length, so the walk
///   can step over it. Whether the *decoder* may proceed past it is a different
///   question, and `parse_main_header` answers it with `Unsupported`.
///
/// Returns the segments in codestream order and the offset of the `SOT` that
/// ended the header. When the walk stops before that `SOT`, the offset is
/// the error that stopped it instead, and the segments are those located
/// before it, so the caller can judge them first and a damaged segment is
/// reported on every prefix that holds it, as in the whole file:
///
/// - [`Error::Incomplete`] when the input ends before the first `SOT` marker
///   is whole. The walk reads only marker codes and lengths here, so running
///   out of input means the input was cut short (or a length was damaged to
///   reach past it, which looks the same);
/// - [`Error::Codestream`] for a non-marker where a marker must be, `SOC`,
///   `SOD` or `EOC` before any tile-part, and more than
///   [`MAX_MAIN_HEADER_SEGMENTS`] segments;
/// - [`Error::Marker`] for a length below 2.
///
/// The walk reads each segment's marker and length once, so a walk on more
/// of the same input that starts where this one stopped locates the
/// segments this one did not, as a walk from the start would.
fn walk_main_header(bytes: &[u8], pos: usize, located: usize) -> Walk<'_> {
    let mut cur = Cursor::at(bytes, pos);
    let mut segments = Vec::new();
    let mut stopped;
    let end = loop {
        stopped = cur.pos;
        let Ok(code) = cur.u16() else {
            break Err(cut_short("before its first `SOT` marker"));
        };
        match code {
            // The first SOT ends the main header; point the offset back at it.
            marker::SOT => break Ok(cur.pos - 2),

            // A second SOC, or a delimiter that belongs to a tile-part, means
            // the header is malformed rather than merely unfamiliar.
            marker::SOC | marker::SOD | marker::EOC => {
                break Err(Error::codestream(format!(
                    "unexpected marker {code:#06X} before any tile-part"
                )));
            }

            _ if !marker::is_marker(code) => {
                break Err(Error::codestream(format!(
                    "expected a marker in the main header, found {code:#06X}"
                )));
            }

            // Everything else is located, not interpreted.
            _ => {
                // A segment-less marker advances only two bytes, so a run of
                // them would grow `segments` at ~12x the input. Bound it: no
                // conformant main header comes close, and the cap keeps a hostile
                // input's allocation proportional to nothing but this constant.
                if located + segments.len() == MAX_MAIN_HEADER_SEGMENTS {
                    break Err(Error::codestream(format!(
                        "main header has more than {MAX_MAIN_HEADER_SEGMENTS} marker segments"
                    )));
                }
                let body = if marker::has_segment(code) {
                    match main_header_segment(&mut cur) {
                        Err(fault) => break Err(fault),
                        Ok(Some(body)) => body,
                        Ok(None) => {
                            break Err(cut_short(&format!(
                                "in its {} segment",
                                marker::describe(code)
                            )));
                        }
                    }
                } else {
                    &[][..]
                };
                #[cfg(test)]
                tests::MAIN_HEADER_BYTES.with(|walked| {
                    walked.set(walked.get() + (cur.pos - stopped) as u64);
                });
                segments.push(Segment {
                    code,
                    body,
                    at: cur.pos - body.len(),
                });
            }
        }
    };
    Walk {
        segments,
        end,
        stopped,
    }
}

/// The body of the main-header segment whose marker the walk just read, as
/// [`segment`] reads it, or `None` when the input ends inside its length or
/// its body: a cut, not a malformed segment.
fn main_header_segment<'a>(cur: &mut Cursor<'a>) -> Result<Option<&'a [u8]>> {
    let Ok(len) = cur.u16() else {
        return Ok(None);
    };
    if len < 2 {
        return Err(Error::marker("marker segment length below 2"));
    }
    Ok(cur.take(usize::from(len) - 2).ok())
}

/// The input ends inside the main header, at `place`.
fn cut_short(place: &str) -> Error {
    Error::incomplete(format!("the input ends inside the main header, {place}"))
}

/// Where a parse of a main header stopped when the input ended inside it,
/// so that a parse of more of the same input goes on from there instead of
/// from `SOC` ([`parse_header_resumed`]): where the walk stopped, and what
/// the segments before it set. It holds no copy of the input: the `PPM`
/// data are kept as offsets into it.
pub(crate) struct MainCut {
    /// The bytes the parse had.
    len: usize,
    /// Where the walk goes on ([`Walk::stopped`]).
    pos: usize,
    /// The segments located before `pos`.
    located: usize,
    /// What the segments judged set, once there is a `SIZ`.
    judge: Option<Box<Judge>>,
    /// A Part 2 or unknown marker met, after which no segment is judged.
    unsupported: Option<Error>,
}

impl MainCut {
    /// The bytes the parse had: a later parse goes on from here only on an
    /// input of at least as many bytes, which starts with these.
    pub(crate) fn len(&self) -> usize {
        self.len
    }
}

/// A parsed main header, the offset of its first `SOT`, and its `PPM`
/// data, checked in place.
type MainParts = (MainHeader, usize, Ppm);

/// A parse of a main header that failed: the error, where the input ends
/// inside the header, where the parse stopped, to go on from, and the
/// offset of the first `SOT` where the walk reached it. A parse that fails
/// once the walk reached `SOT` read only the bytes before it, so the same
/// bytes there give the same error, however many follow.
pub(crate) type Stopped = (Error, Option<Box<MainCut>>, Option<usize>);

/// What the main header's segments set as [`parse_main_header`] judges
/// them in codestream order: its `SIZ`, and what the segments after it set.
struct Judge {
    siz: Siz,
    set: Judged,
}

/// [`Judge::set`].
#[derive(Default)]
struct Judged {
    overrides: OverrideState,
    /// TLM entries met so far, which is the tile index an `ST = 0` entry
    /// implies.
    tlm_entries: usize,
    poc: Vec<PocVolume>,
    crg: Option<Vec<(u16, u16)>>,
    /// `CAP` and `CPF`, each at most once: `Some(ccap15)` once a CAP is read.
    cap: Option<Option<Ccap15>>,
    cpf: Option<Cpf>,
    /// Packed packet headers (A.7.4), collected as `Zppm` and where its
    /// `Ippm` is in the input, and checked in place after the walk by
    /// `check_ppm`.
    ppm: Vec<(u8, std::ops::Range<usize>)>,
}

impl Judge {
    /// Judge `segments`, the main header's after its `SIZ`, in codestream
    /// order. Returns the refusal of a Part 2 or unknown marker, at which
    /// it stops: the segments after it are not judged.
    fn judge(&mut self, segments: &[Segment<'_>]) -> Result<Option<Error>> {
        let mut overrides = OverrideReader::resume(
            &self.siz,
            Place::Main,
            std::mem::take(&mut self.set.overrides),
        );
        let judged = self.set.judge(&mut overrides, segments);
        self.set.overrides = overrides.into_state();
        judged
    }
}

impl Judged {
    fn judge(
        &mut self,
        overrides: &mut OverrideReader<'_>,
        segments: &[Segment<'_>],
    ) -> Result<Option<Error>> {
        let siz = overrides.siz;
        for seg in segments {
            let body = || Cursor::new(seg.body);
            if overrides.read(seg.code, || Ok(body()))? {
                continue;
            }
            match seg.code {
                marker::SIZ => {
                    return Err(Error::codestream("duplicate `SIZ` marker"));
                }
                // Comment: recognized, carries nothing the decoder needs.
                marker::COM => {}

                // Length markers (A.7): pointers into the codestream, not decode
                // parameters — the packet and tile-part structures they describe
                // are read from the codestream itself, so decoding is identical
                // with them present or absent. TLM's entries are validated and
                // dropped, since no decode step reads them and a header can hold
                // millions; PLM's packet lengths are skipped as OpenJPEG skips
                // them (`opj_j2k_read_plm` reads nothing past `Zplm`).
                marker::TLM => decode_tlm(body(), siz, &mut self.tlm_entries, |_| {})?,
                marker::PLM => decode_plm(body())?,

                // Progression-order change (A.6.6): a sequence of progression volumes
                // that replaces COD's single order for the whole codestream. Volumes
                // accumulate across markers.
                marker::POC => decode_poc(body(), siz, &mut self.poc)?,

                // Component registration (A.9.1): sub-pixel display offsets, recorded
                // but not applied. One CRG per codestream (main-header only).
                marker::CRG => {
                    if self.crg.replace(decode_crg(body(), siz)?).is_some() {
                        return Err(Error::codestream("duplicate `CRG` marker"));
                    }
                }

                // PLT is the tile-part-header form of PLM (A.7.3); in the main
                // header it is a malformed codestream, not a missing feature.
                marker::PLT => {
                    return Err(Error::codestream(
                        "`PLT` is a tile-part-header marker; it is not permitted in the main header",
                    ));
                }

                // Packed packet headers in the main header (A.7.4): `Zppm` orders
                // this marker among the header's PPM markers, and the rest is `Ippm`.
                // Collected here and checked after the walk; a tile-part
                // then sources its packet headers from its chunk (see `walk_tiles`).
                marker::PPM => {
                    let mut b = body();
                    let zppm = b.u8()?;
                    // The rest of the body, by where it is in the input.
                    self.ppm.push((zppm, seg.at + 1..seg.at + seg.body.len()));
                }

                // Extended capabilities (ISO/IEC 15444-1 A.5.2) and the
                // corresponding profile (ISO/IEC 15444-15 A.6): one of each per
                // codestream.
                marker::CAP => {
                    let ccap15 = decode_cap(body())?;
                    if self.cap.replace(ccap15).is_some() {
                        return Err(Error::codestream("duplicate `CAP` marker"));
                    }
                    if ccap15.is_some_and(|c| !c.rgn()) {
                        overrides.forbid_rgn()?;
                    }
                }
                marker::CPF => {
                    if self.cpf.replace(decode_cpf(body())?).is_some() {
                        return Err(Error::codestream("duplicate `CPF` marker"));
                    }
                }

                // PPT belongs in a tile-part header, and SOP and EPH in the
                // packet data or the packed headers (Table A.2). Like PLT, in the
                // main header they are a malformed codestream, not a missing
                // feature.
                marker::PPT | marker::SOP | marker::EPH => {
                    return Err(Error::codestream(format!(
                        "{} is not permitted in the main header",
                        marker::describe(seg.code)
                    )));
                }

                // A JPEG 2000 Part 2 codestream marker (ISO/IEC 15444-2). Named so
                // the rejection says which Part 2 feature blocks the decode —
                // multiple-component transforms, non-linearity, extra bit depths —
                // rather than reading as a bare unknown code.
                code if marker::PART2.contains(&code) => {
                    return Ok(Some(Error::unsupported(format!(
                        "{} is a JPEG 2000 Part 2 marker, outside the Part 1 subset",
                        marker::describe(seg.code)
                    ))));
                }

                // The reserved segment-less range is *defined* to carry nothing, so
                // it is the one thing that can be passed over safely.
                code if marker::RESERVED_NO_SEGMENT.contains(&code) => {}

                // Any other marker this decoder does not know. The walk stepped over
                // its segment — that is what lets the header be traversed at all —
                // but we will not decode past it: every marker code is allocated by
                // some part of the standard, and an unknown one may well change what
                // the packet data means. Guessing that it is ignorable would trade
                // a clean rejection for a silently wrong image.
                other => {
                    return Ok(Some(Error::unsupported(format!(
                        "unrecognized marker {other:#06X} in the main header"
                    ))));
                }
            }
        }
        Ok(None)
    }
}

/// Parse the main header up to (but not into) the first `SOT`.
///
/// Returns the decoded [`MainHeader`] and the byte offset of that `SOT` marker,
/// which is where tile-part walking (issue #6) begins. Stops before any
/// entropy-coded data, so it never touches packet bytes.
///
/// The header is walked by [`walk_main_header`] first, then each located
/// segment is interpreted in codestream order.
fn parse_main_header(bytes: &[u8]) -> Result<MainParts> {
    parse_main_header_from(bytes, None).map_err(|(error, ..)| error)
}

/// [`parse_main_header`], going on from `from`, where a parse of the start
/// of the same input stopped. Where the input ends inside the header, the
/// error comes with where this parse stopped, to go on from.
fn parse_main_header_from(
    bytes: &[u8],
    from: Option<Box<MainCut>>,
) -> std::result::Result<MainParts, Stopped> {
    let fail = |error: Error| (error, None, None);
    let (pos, located, judge, unsupported) = match from.map(|cut| *cut) {
        Some(cut) => (cut.pos, cut.located, cut.judge, cut.unsupported),
        None => {
            // 0 bytes, or `FF` alone, may still become `SOC`.
            if bytes.len() < 2 && marker::SOC.to_be_bytes().starts_with(bytes) {
                return Err(fail(Error::incomplete(
                    "the input ends before the codestream's `SOC` marker is whole",
                )));
            }
            if Cursor::at(bytes, 0).u16().ok() != Some(marker::SOC) {
                return Err(fail(Error::codestream(
                    "does not start with the `SOC` marker",
                )));
            }
            (2, 0, None, None)
        }
    };

    // The segments before a cut or a structural fault are judged first, in
    // codestream order, so a damaged segment before the cut is reported as
    // it would be in the whole file; `end` reports the cut or the fault only
    // once those all pass. OpenJPEG reads the header in the same order.
    let walk = walk_main_header(bytes, pos, located);
    let located = located + walk.segments.len();
    // A fault in a header the walk ran through to `SOT`.
    let ended = walk.end.as_ref().ok().copied();
    let fail = |error: Error| (error, None, ended);
    // Where the input ends inside the header, where to go on from.
    let cut = |error: Error, judge: Option<Box<Judge>>, unsupported: Option<Error>| {
        let cut = matches!(error, Error::Incomplete(_)).then(|| {
            Box::new(MainCut {
                len: bytes.len(),
                pos: walk.stopped,
                located,
                judge,
                unsupported,
            })
        });
        (error, cut, None)
    };

    let mut segments = walk.segments.as_slice();
    let mut judge = match judge {
        Some(judge) => judge,
        None => {
            // SIZ shall be the first marker segment after SOC (A.6).
            let Some((first, rest)) = segments.split_first() else {
                return Err(match walk.end {
                    Ok(_) => fail(Error::codestream("main header has no marker segments")),
                    Err(end) => cut(end, None, None),
                });
            };
            if first.code != marker::SIZ {
                return Err(fail(Error::codestream(
                    "`SIZ` must be the first marker after `SOC`",
                )));
            }
            let siz = decode_siz(Cursor::new(first.body)).map_err(fail)?;

            // Judge the image before its coding parameters, so a codestream outside the
            // subset reports the *image* feature that blocks it (an origin, a tile grid)
            // rather than whichever coding-style bit COD happens to trip on first. Both
            // are `Unsupported`; this is about which reason is useful to read.
            validate_geometry(&siz).map_err(fail)?;
            check_sample_container(&siz).map_err(fail)?;
            segments = rest;
            Box::new(Judge {
                siz,
                set: Judged::default(),
            })
        }
    };

    // A marker this decoder does not read, held until the walk is known to
    // have reached `SOT`: see below.
    let unsupported = match unsupported {
        Some(error) => Some(error),
        None => judge.judge(segments).map_err(fail)?,
    };

    // A Part 2 or unknown marker is refused only once the walk reaches the
    // first `SOT`. Before that the header may still be cut (and the next
    // bytes may show it damaged), and a walk that stops on a structural
    // fault has likely lost sync, so the code was damage, not a marker: a
    // damaged first `SOT` is stepped over as an unknown marker and the walk
    // stops at the `SOD` after it. The tile-part header calls such a code
    // lost sync the same way (`lost_sync`).
    if let Some(error) = unsupported {
        return Err(match walk.end {
            Ok(_) => fail(error),
            Err(end) => cut(end, Some(judge), Some(error)),
        });
    }

    // Every segment the input holds is valid. What is left needs the whole
    // header: whether COD and QCD are there, the resolved components (a later
    // COC can change a component's levels, and so the subbands its
    // quantization must cover), and the PPM chunk order.
    let sot_offset = match walk.end {
        Ok(offset) => offset,
        Err(end) => return Err(cut(end, Some(judge), None)),
    };
    let Judge {
        siz,
        set:
            Judged {
                overrides,
                tlm_entries: _,
                poc,
                crg,
                cap,
                cpf,
                ppm,
            },
    } = *judge;
    let mut overrides = overrides.overrides;
    let finish = || {
        let cod = (overrides.cod.take())
            .ok_or_else(|| Error::codestream("missing required `COD` marker"))?;
        let qcd = (overrides.qcd.take())
            .ok_or_else(|| Error::codestream("missing required `QCD` marker"))?;

        // Start from COD/QCD's defaults, then lay each override over its component.
        // That is the whole of A.6.2's and A.6.5's resolution rule at the main
        // header's level; `resolve_tile_header` continues the ladder for a tile.
        let mut header = MainHeader::new(siz, cod, qcd);
        header.poc = poc;
        header.crg = crg.unwrap_or_default();
        header.ccap15 = cap.flatten();
        header.cpf = cpf;
        overrides.lay_over(&mut header.components);

        validate_resolved(&header, None)?;
        let ppm = check_ppm(bytes, ppm)?;
        Ok((header, sot_offset, ppm))
    };
    finish().map_err(fail)
}

/// [`parse_header`], going on from `from`, where a parse of the start of
/// the same input stopped as the input ended inside the main header: `from`
/// must have been made from at most [`MainCut::len`] bytes of the start of
/// `bytes`. It gives what `parse_header` gives, and where the input still
/// ends inside the header, where this parse stopped, to go on from. Each
/// segment is read once over the parses that go on from each other, so
/// parses after each piece of a header that arrives in pieces read it
/// about once in all.
pub(crate) fn parse_header_resumed(
    bytes: &[u8],
    from: Option<Box<MainCut>>,
) -> std::result::Result<ParsedHeader, Stopped> {
    debug_assert!(from.as_ref().is_none_or(|cut| cut.len <= bytes.len()));
    let (header, sot_offset, ppm) = parse_main_header_from(bytes, from)?;
    Ok(ParsedHeader {
        header,
        sot_offset,
        ppm,
    })
}

/// Check the invariants that only hold once a header's per-component parameters
/// are resolved — whichever header level resolved them. A tile-part COD/QCD pair
/// can break one the main header kept, so this runs for every tile header too,
/// not just the main one.
fn validate_resolved(header: &MainHeader, tile: Option<usize>) -> Result<()> {
    // A `CAP` that says each tile-component holds one kind of code-block
    // (HTDECLARED, ISO/IEC 15444-15 A.3.2) rules out a MIXED style. The
    // style is per tile-component and `CAP` may follow COD or COC in the
    // main header, so this is checked on the resolved parameters.
    if header.ccap15.is_some_and(|c| c.ht_declared()) {
        use markers::code_block_style::HT_MIXED;
        if let Some(index) = header
            .components
            .iter()
            .position(|p| p.coding.code_block_style & HT_MIXED != 0)
        {
            return Err(Error::marker(format!(
                "component {index} has a MIXED code-block style, but `CAP` says each \
                 tile-component holds one kind of code-block (`Ccap15` bits 15-14 are 10)"
            )));
        }
    }
    // A quantization default or override must cover every subband its
    // component decomposes into: 3·NL + 1 entries for the none/expounded
    // styles (derived's single entry is enforced in `decode_quant`, and excess
    // entries are ignored, as OpenJPEG does). NL is only known here, after the
    // overrides are resolved; discovering the shortfall per subband at decode
    // time would misreport a malformed marker as a geometry inconsistency.
    for (index, params) in header.components.iter().enumerate() {
        let needed = 3 * usize::from(params.coding.decomposition_levels) + 1;
        if params.quant.style != QuantStyle::ScalarDerived && params.quant.steps.len() < needed {
            return Err(Error::marker(format!(
                "component {index} carries {} quantization step entries but its {} \
                 decomposition levels need {needed}",
                params.quant.steps.len(),
                params.coding.decomposition_levels
            )));
        }
        // The wavelet constrains the quantization style (E.1 ties reversible
        // to no quantization, irreversible to scalar). OpenJPEG decodes both
        // non-conformant pairings: style-0 entries still carry exponents, so
        // it derives 9/7 steps with mantissa 0 and reconstructs. This crate
        // accepts the 5/3-with-scalar direction to match the oracle (the
        // reversible path ignores the mantissas — same output) but rejects
        // 9/7-with-none rather than adopt the oracle's zero-mantissa
        // interpretation of a stream the standard forbids — a documented
        // stricter-than-oracle call (docs/openjpeg-departures.md), relaxed if a real
        // file ever trips it.
        if params.coding.transform == Transform::Irreversible97
            && params.quant.style == QuantStyle::None
        {
            return Err(Error::marker(format!(
                "component {index} pairs the 9/7 wavelet with the no-quantization style"
            )));
        }
    }

    // The color transform is signaled by COD but constrains SIZ, so it can
    // only be checked once both are read. On an image of fewer than three
    // components it is skipped, as OpenJPEG skips it (`mct::applies`).
    if crate::mct::applies(
        header.cod.multiple_component_transform,
        header.siz.components.len(),
    ) {
        crate::mct::check_geometry(&header.siz.components)?;
        // Which color transform applies follows from the wavelet, and the
        // wavelet is per component once COC is in play: 5/3 is RCT (integers),
        // 9/7 is ICT (floats). The three components must share it — a mix
        // reconstructs some as integers and some as floats and describes a
        // transform that does not exist: G.2 allows RCT only with the 5/3
        // and G.3 ICT only with the 9/7, so a mix is an illegal `COD`/`COC`
        // pairing, as `mct::check_geometry`'s faults are. OpenJPEG reads the
        // type off component 0.
        let transform = header.components[0].coding.transform;
        for (index, params) in header.components.iter().take(3).enumerate() {
            if params.coding.transform != transform {
                let place = match tile {
                    Some(tile) => format!("tile {tile}"),
                    None => "the main header".to_string(),
                };
                return Err(Error::marker(format!(
                    "in {place}, the color transform applies but component {index} uses a \
                     different wavelet than component 0; the transform is undefined over a mix"
                )));
            }
        }
    }

    Ok(())
}

/// Refuse a component whose sample range does not fit the `i32` container
/// (unsigned 32 bits, or more than 32), from SIZ alone. It is a header fault,
/// so it is found before any tile is read. OpenJPEG 2.5.0 is stricter: it
/// refuses every depth over 31 bits at SIZ, signed 32 included. This decoder
/// accepts signed 32 on purpose, since it fits `i32` (a deliberate
/// deviation, #167; see `docs/openjpeg-departures.md`); unsigned 32 and anything above 32
/// are refused. `image::assemble` repeats the check for headers built by hand.
fn check_sample_container(siz: &Siz) -> Result<()> {
    for (index, comp) in siz.components.iter().enumerate() {
        let fits = if comp.signed {
            comp.bit_depth <= 32
        } else {
            comp.bit_depth <= 31
        };
        if !fits {
            return Err(Error::unsupported(format!(
                "component {index} depth {} ({}) exceeds the i32 sample container",
                comp.bit_depth,
                if comp.signed { "signed" } else { "unsigned" }
            )));
        }
    }
    Ok(())
}

/// Enforce the decoded geometry subset on the SIZ fields: a well-formed image
/// and tile grid, bounded in tile count. The image and tile origins may be
/// non-zero (Annex B's reference grid), so this checks the Table A-9
/// constraints that a non-zero origin makes load-bearing, then bounds the tile
/// count before it reaches the buffer allocations. The image area is held to
/// the caller's sample limit later, once the options are known
/// (`samples::check_codestream`).
fn validate_geometry(siz: &Siz) -> Result<()> {
    if siz.x_size == 0 || siz.y_size == 0 {
        return Err(Error::marker("`SIZ` declares a zero-size image"));
    }
    // Table A-9: `0 <= XOsiz < Xsiz`. An origin at or past the far edge encloses
    // no image, so it is a malformed field, not an undecoded feature.
    if siz.x_offset >= siz.x_size || siz.y_offset >= siz.y_size {
        return Err(Error::marker(format!(
            "image offset ({}, {}) is not inside the reference grid {}x{}",
            siz.x_offset, siz.y_offset, siz.x_size, siz.y_size
        )));
    }
    if siz.tile_width == 0 || siz.tile_height == 0 {
        return Err(Error::marker("`SIZ` declares a zero-size tile"));
    }
    // Table A-9: `XTOsiz <= XOsiz` and `XTOsiz + XTsiz > XOsiz`. The first keeps
    // the tile grid from starting to the right of the image; the second keeps
    // the first tile column non-empty (its rect clips to `[XOsiz, …)`), without
    // which `tile_rect` would hand `resolution_geoms` an empty leading tile.
    if siz.tile_x_offset > siz.x_offset || siz.tile_y_offset > siz.y_offset {
        return Err(Error::marker(format!(
            "tile offset ({}, {}) is past the image offset ({}, {})",
            siz.tile_x_offset, siz.tile_y_offset, siz.x_offset, siz.y_offset
        )));
    }
    if u64::from(siz.tile_x_offset) + u64::from(siz.tile_width) <= u64::from(siz.x_offset)
        || u64::from(siz.tile_y_offset) + u64::from(siz.tile_height) <= u64::from(siz.y_offset)
    {
        return Err(Error::marker(format!(
            "tile ({}x{} at offset ({}, {})) does not reach the image offset ({}, {})",
            siz.tile_width,
            siz.tile_height,
            siz.tile_x_offset,
            siz.tile_y_offset,
            siz.x_offset,
            siz.y_offset,
        )));
    }
    // A component sub-sampled past the image's extent holds no sample of it
    // (ISO B.2, Eq. B-2 gives `x0 == x1` or `y0 == y1`). A single tile may
    // hold none of a component, but the image must hold some: OpenJPEG
    // fails to decode such a component.
    for comp in 0..siz.components.len() {
        if siz.component_rect(comp).is_some_and(|rect| rect.is_empty()) {
            return Err(Error::marker(format!(
                "component {comp} holds no sample in the image"
            )));
        }
    }
    // `Isot` is a `u16` running 0..=65534 (Table A-10), so a grid finer than
    // that has tiles no tile-part can name. The bound also caps the per-tile
    // bookkeeping — one resolved header and one geometry walk each — that the
    // sample budget alone does not: a 1×1 tile costs a header but almost no
    // samples.
    const MAX_TILES: u32 = 65535;
    let tiles = siz.num_tiles();
    if tiles > MAX_TILES {
        return Err(Error::marker(format!(
            "tile grid is {}x{} = {tiles} tiles, past the {MAX_TILES}-tile limit on `Isot`",
            siz.tile_grid().0,
            siz.tile_grid().1,
        )));
    }
    Ok(())
}

/// Decode SIZ — image and tile geometry plus every component's depth, sign, and
/// sub-sampling (A.5.1).
///
/// Parses all `Csiz` components. Whether the decoder can *reconstruct* them is
/// a separate question, enforced by [`validate_geometry`] once the whole main
/// header is read, and by the sample limit after it, so a
/// multi-component codestream still parses cleanly here.
///
/// `Ssiz` is a depth-minus-one in the low 7 bits with the sign in bit 7, so the
/// declared depth is `1..=128`; the standard caps it at 38 (Table A-11) and
/// anything above that is a malformed field, not an unsupported feature.
fn decode_siz(mut b: Cursor<'_>) -> Result<Siz> {
    let _rsiz = b.u16()?; // capabilities / profile — not needed by the decoder
    let x_size = b.u32()?;
    let y_size = b.u32()?;
    let x_offset = b.u32()?;
    let y_offset = b.u32()?;
    let tile_width = b.u32()?;
    let tile_height = b.u32()?;
    let tile_x_offset = b.u32()?;
    let tile_y_offset = b.u32()?;
    let csiz = b.u16()?;

    if csiz == 0 {
        return Err(Error::marker("`SIZ` declares zero components"));
    }
    if csiz > markers::MAX_COMPONENTS {
        return Err(Error::marker(format!(
            "`SIZ` declares {csiz} components, above the limit of {}",
            markers::MAX_COMPONENTS
        )));
    }
    // Each component record is 3 bytes. Check the segment can actually hold them
    // before reserving, so a lying `Csiz` cannot steer the allocation.
    if b.remaining() != 3 * csiz as usize {
        return Err(Error::marker(format!(
            "`SIZ` has {} bytes for {csiz} component records, expected {}",
            b.remaining(),
            3 * csiz as usize,
        )));
    }

    let mut components = Vec::with_capacity(csiz as usize);
    for index in 0..csiz {
        let ssiz = b.u8()?;
        let x_sampling = b.u8()?;
        let y_sampling = b.u8()?;
        let bit_depth = (ssiz & 0x7F) + 1;
        if bit_depth > 38 {
            return Err(Error::marker(format!(
                "component {index} declares bit depth {bit_depth}, above the limit of 38"
            )));
        }
        if x_sampling == 0 || y_sampling == 0 {
            return Err(Error::marker(format!(
                "component {index} declares a zero sub-sampling factor ({x_sampling}, {y_sampling})"
            )));
        }
        components.push(SizComponent {
            bit_depth,
            signed: ssiz & 0x80 != 0,
            x_sampling,
            y_sampling,
        });
    }
    b.expect_consumed("`SIZ`")?;

    let siz = Siz {
        x_size,
        y_size,
        x_offset,
        y_offset,
        tile_width,
        tile_height,
        tile_x_offset,
        tile_y_offset,
        components,
    };
    // Geometry legality (`validate_geometry`) and the sample limit
    // (`samples::check_codestream`) are the callers' to apply, in that order,
    // so this function stays a pure reader of the marker segment.
    Ok(siz)
}

/// Decode COD — default coding style (A.6.1): transform, decomposition depth,
/// progression, layers, code-block size/style, precinct sizes. All six Part 1
/// style flags and both color transforms are accepted, and Part 2's array MCT
/// is rejected. The HTJ2K style bits are kept for [`check_block_coder`].
fn decode_cod(mut b: Cursor<'_>) -> Result<Cod> {
    // Scod bit 0: user-defined precincts in SPcod. Bit 1: SOP may precede each
    // packet. Bit 2: EPH follows each packet header. Bits 3-7 are reserved.
    let scod = b.u8()?;
    if scod & 0xF8 != 0 {
        return Err(Error::marker(format!(
            "`COD` sets reserved `Scod` bits {:#04X}",
            scod & 0xF8
        )));
    }
    let explicit_precincts = scod & 0x01 != 0;
    let use_sop = scod & 0x02 != 0;
    let use_eph = scod & 0x04 != 0;

    let code = b.u8()?;
    let progression = Progression::from_u8(code)
        .ok_or_else(|| Error::marker(format!("reserved progression order {code}")))?;

    // Every packet costs at least one byte, so a layer count is bounded by the
    // tile-part in practice; a declared zero is malformed (ISO Table A-16).
    let layers = b.u16()?;
    if layers == 0 {
        return Err(Error::marker("`COD` declares zero quality layers"));
    }

    // SGcod multiple-component transform: 0 = none, 1 = the Part 1 color
    // transform over the first three components. 2 selects Part 2's array MCT,
    // which is a different feature entirely.
    let mct = b.u8()?;
    let multiple_component_transform = match mct {
        0 => false,
        1 => true,
        other => {
            return Err(Error::unsupported(format!(
                "multiple-component transform type {other}; only the Part 1 color transform is decoded"
            )));
        }
    };

    // Maximal precincts (PPx=PPy=15) when Scod bit 0 is clear, signaled by an
    // empty list.
    let coding = decode_coding(&mut b, "`COD`", explicit_precincts)?;
    b.expect_consumed("`COD`")?;

    Ok(Cod {
        progression,
        layers,
        use_sop,
        use_eph,
        multiple_component_transform,
        coding,
    })
}

/// The most progression volumes a tile's walk will honor. This is a decode
/// guard one volume above OpenJPEG's limit: its `opj_tcp_t::pocs` array has
/// 32 entries, and `opj_j2k_read_poc` refuses ("Too many POCs") a count of 32
/// or more, so it reads at most 31. The standard sets
/// no limit, but each volume re-enumerates the packet space and a duplicate
/// emission consumes no bitstream bytes, so an uncapped list is a quadratic
/// work bomb: `V` volumes over `P` one-byte packets cost `V·P` dedup probes
/// while the input pays for `P + 7V` bytes. The cap is enforced wherever
/// volumes accumulate — per marker and across a tile's parts — and again on the
/// list a tile resolves to ([`resolved_poc_len`]).
const MAX_POC_VOLUMES: usize = 32;

/// How many progression volumes `tile` walks over `main`: its own when its
/// first tile-part has a POC, which replaces the main header's, and otherwise
/// the main header's followed by any from later tile-parts (see
/// `resolve_tile_header`).
fn resolved_poc_len(main: &MainHeader, tile: &TileHeader) -> usize {
    if tile.poc_in_first_part {
        tile.poc.len()
    } else {
        main.poc.len() + tile.poc.len()
    }
}

/// Reject a progression-volume count past [`MAX_POC_VOLUMES`].
fn check_poc_budget(volumes: usize) -> Result<()> {
    if volumes > MAX_POC_VOLUMES {
        return Err(Error::limit_fixed(
            crate::LimitKind::PocVolumes,
            format!(
                "the `POC` markers declare {volumes} progression volumes for a tile, over the \
             limit of {MAX_POC_VOLUMES}"
            ),
        ));
    }
    Ok(())
}

/// Decode a POC marker (A.6.6, Table A-32): a sequence of progression volumes.
///
/// Each volume is `RSpoc`(1) `CSpoc`(1 or 2) `LYEpoc`(2) `REpoc`(1) `CEpoc`(1 or
/// 2) `Ppoc`(1). The component fields are two bytes once the image has 257 or
/// more components (like `Ccoc`/`Cqcc`), so the whole volume is `7` or `9` bytes,
/// and the marker body must be a whole number of them. `CSpoc`/`CEpoc` are read
/// against the component count; `LYEpoc` is clamped to the layer count later,
/// where it is known for certain.
///
/// Volumes append to any already in `into`: several POC markers in one header,
/// or in the tile-parts of one tile, form one sequence, as in OpenJPEG's
/// `opj_j2k_read_poc`. A tile's sequence then replaces the main header's when
/// it starts in the tile's first tile-part (see `resolve_tile_header`).
fn decode_poc(mut b: Cursor<'_>, siz: &Siz, into: &mut Vec<PocVolume>) -> Result<()> {
    let comp_room = if siz.components.len() < 257 { 1 } else { 2 };
    let volume_size = 5 + 2 * comp_room;
    let body_len = b.remaining();
    if body_len == 0 || !body_len.is_multiple_of(volume_size) {
        return Err(Error::marker(format!(
            "`POC` body is {body_len} bytes, not a whole number of {volume_size}-byte volumes"
        )));
    }
    check_poc_budget(into.len() + body_len / volume_size)?;
    let read_comp = |b: &mut Cursor<'_>| -> Result<u16> {
        if comp_room == 1 {
            Ok(u16::from(b.u8()?))
        } else {
            b.u16()
        }
    };
    for _ in 0..body_len / volume_size {
        let res_start = b.u8()?;
        let comp_start = read_comp(&mut b)?;
        let layer_end = b.u16()?;
        let res_end = b.u8()?;
        let comp_end = read_comp(&mut b)?;
        let progression = Progression::from_u8(b.u8()?)
            .ok_or_else(|| Error::marker("`POC` volume sets a reserved progression order"))?;
        // A volume that encloses nothing would consume no packets and desync
        // nothing, but it is a malformed field, not a no-op the encoder meant.
        // `LYEpoc` shares the rule: Table A-33 gives it the range 1–65535, so a
        // zero-layer volume is a malformed field too, rejected here rather than
        // surfacing later as a less precise desync error.
        if res_end <= res_start || comp_end <= comp_start || layer_end == 0 {
            return Err(Error::marker(format!(
                "`POC` volume has an empty range: resolutions [{res_start}, {res_end}), \
                 components [{comp_start}, {comp_end}), layers [0, {layer_end})"
            )));
        }
        into.push(PocVolume {
            res_start,
            res_end,
            comp_start,
            comp_end,
            layer_end,
            progression,
        });
    }
    Ok(())
}

/// Decode the `SPcod`/`SPcoc` tail shared by COD and COC (Tables A-12, A-14):
/// decomposition levels, the two code-block exponents, the style byte, the
/// wavelet, and — when `explicit_precincts` — the per-resolution precinct sizes.
/// `origin` names the marker for error messages.
///
/// The precinct flag lives in `Scod`/`Scoc`, not here, so the caller reads it and
/// passes it down. When it is clear the partition is maximal and
/// `precinct_sizes` comes back empty.
fn decode_coding(b: &mut Cursor<'_>, origin: &str, explicit_precincts: bool) -> Result<Coding> {
    let decomposition_levels = b.u8()?;
    // Table A-15: 0–32 decomposition levels; 33–255 are reserved. A reserved
    // field encoding rejects at parse, like the wavelet and style bytes below.
    if decomposition_levels > 32 {
        return Err(Error::marker(format!(
            "{origin} sets reserved decomposition level count {decomposition_levels} (max 32)"
        )));
    }
    let code_block_width = b.u8()?;
    let code_block_height = b.u8()?;
    // Every bit is allocated (Table A-19, ISO/IEC 15444-15 A.4), so the byte
    // is kept whole; `check_block_coder` refuses the coders not yet decoded.
    let code_block_style = b.u8()?;
    let transform = match b.u8()? {
        0 => Transform::Irreversible97,
        1 => Transform::Reversible53,
        other => {
            return Err(Error::marker(format!(
                "{origin} sets reserved wavelet transform {other}"
            )));
        }
    };
    // One `SPcod` precinct byte per resolution — `NL + 1` of them, coarsest
    // first — each packing `PPx` in the low nibble and `PPy` in the high one
    // (Table A-21). They are exponents on that *resolution's* grid, so the same
    // byte means a different span at every level.
    let precinct_sizes = if explicit_precincts {
        let mut sizes = Vec::with_capacity(usize::from(decomposition_levels) + 1);
        for resolution in 0..=usize::from(decomposition_levels) {
            let byte = b.u8()?;
            let (ppx, ppy) = (byte & 0x0F, byte >> 4);
            // A 2^0 precinct is legal only at the coarsest resolution (Table
            // A-21). Above it the precinct is halved onto the subband grid, so a
            // zero exponent would ask for a 2^-1 code-block partition — the
            // geometry is not merely unusual, it does not exist.
            if resolution > 0 && (ppx == 0 || ppy == 0) {
                return Err(Error::marker(format!(
                    "{origin} sets precinct 2^{ppx} x 2^{ppy} at resolution {resolution}; \
                     a zero exponent is permitted only at resolution 0"
                )));
            }
            sizes.push((ppx, ppy));
        }
        sizes
    } else {
        Vec::new()
    };

    // The standard bounds each code-block exponent at 2^10 and their sum at
    // 2^12 (Table A-18). OpenJPEG refuses the field when it reads the header
    // ("Invalid cblkw/cblkh combination"), so a header-only read does too.
    let (xcb, ycb) = (
        u32::from(code_block_width) + 2,
        u32::from(code_block_height) + 2,
    );
    if xcb > 10 || ycb > 10 || xcb + ycb > 12 {
        return Err(Error::marker(format!(
            "code-block size 2^{xcb} x 2^{ycb} is over the 4096-sample limit"
        )));
    }

    Ok(Coding {
        decomposition_levels,
        code_block_width,
        code_block_height,
        code_block_style,
        transform,
        precinct_sizes,
    })
}

/// The component index a COC or QCC applies to (`Ccoc`, `Cqcc`). One byte while
/// `Csiz < 257`, two bytes otherwise (A.6.2, A.6.5) — the width depends on the
/// component count, so SIZ must already be parsed.
fn component_index(b: &mut Cursor<'_>, siz: &Siz, origin: &str) -> Result<usize> {
    let count = siz.components.len();
    let index = if count < 257 {
        usize::from(b.u8()?)
    } else {
        usize::from(b.u16()?)
    };
    if index >= count {
        return Err(Error::marker(format!(
            "{origin} targets component {index}, but `SIZ` declares {count}"
        )));
    }
    Ok(index)
}

/// Decode COC — a coding-style override for one component (A.6.2).
///
/// Returns the component index and the coding parameters that replace COD's for
/// it. `Scoc` carries only the precinct flag; every other bit is reserved.
fn decode_coc(mut b: Cursor<'_>, siz: &Siz) -> Result<(usize, Coding)> {
    let index = component_index(&mut b, siz, "`COC`")?;
    let scoc = b.u8()?;
    let explicit_precincts = scoc & 0x01 != 0;
    // Only bit 0 is defined in `Scoc` (Table A-21). SOP and EPH are signaled
    // once for the tile, in COD's `Scod`, and have no per-component form — so
    // unlike `Scod` there is nothing else here to read. OpenJPEG stores the byte
    // without validating it and consults only bit 0.
    if scoc & 0xFE != 0 {
        return Err(Error::marker(format!(
            "`COC` sets reserved `Scoc` bits {:#04X}",
            scoc & 0xFE
        )));
    }
    let coding = decode_coding(&mut b, "`COC`", explicit_precincts)?;
    b.expect_consumed("`COC`")?;
    Ok((index, coding))
}

/// Decode QCC — a quantization override for one component (A.6.5). The body
/// after `Cqcc` is a `QCD` body, byte for byte.
fn decode_qcc(mut b: Cursor<'_>, siz: &Siz) -> Result<(usize, Qcd)> {
    let index = component_index(&mut b, siz, "`QCC`")?;
    let quant = decode_quant(b, "`QCC`")?;
    Ok((index, quant))
}

/// Decode RGN — a region of interest for one component (A.6.3).
///
/// Returns the component index and its maxshift. `Srgn` selects the ROI style,
/// and `0` (implicit — the maxshift of Annex H) is the only style Part 1
/// defines. OpenJPEG reads the byte and never looks at it, so a codestream using
/// a Part 2 style decodes there as though it were maxshift.
fn decode_rgn(mut b: Cursor<'_>, siz: &Siz) -> Result<(usize, u8)> {
    let index = component_index(&mut b, siz, "`RGN`")?;
    let srgn = b.u8()?;
    if srgn != 0 {
        return Err(Error::unsupported(format!(
            "region-of-interest style {srgn}; only the implicit maxshift (`Srgn` = 0) is decoded"
        )));
    }
    let shift = b.u8()?;
    b.expect_consumed("`RGN`")?;
    Ok((index, shift))
}

/// Decode TLM — tile-part lengths (A.7.1) — appending onto `entries`.
///
/// `Stlm` packs two field widths: `ST` (bits 4–5) is the tile-index width in
/// bytes, where 0 means the index is implied by entry order across all TLM
/// markers, and `SP` (bit 6) selects 16- or 32-bit lengths. `ST = 3` and the
/// reserved bits (0–3 and 7) are illegal encodings; OpenJPEG warns and ignores
/// the whole TLM chain on `ST = 3` or a bad entry size and never looks at the
/// reserved bits, but as with `Scoc` rejecting is stricter and no conformant
/// codestream carries them.
///
/// An entry may only name a tile the grid actually holds. OpenJPEG makes the
/// same range check against its grid.
///
/// `seen` counts the entries of every TLM marker read so far, across markers;
/// each valid entry is handed to `entry`.
fn decode_tlm(
    mut b: Cursor<'_>,
    siz: &Siz,
    seen: &mut usize,
    mut entry: impl FnMut(TlmEntry),
) -> Result<()> {
    b.u8()?; // Ztlm: this marker's position among the TLMs
    let stlm = b.u8()?;
    if stlm & 0x8F != 0 {
        return Err(Error::marker(format!(
            "`TLM` sets reserved `Stlm` bits {:#04X}",
            stlm & 0x8F
        )));
    }
    let st = (stlm >> 4) & 0x3;
    if st == 3 {
        return Err(Error::marker(
            "`TLM` tile-index width `ST` = 3 is not defined",
        ));
    }
    let sp = (stlm >> 6) & 0x1;

    let entry_size = usize::from(st) + 2 * (usize::from(sp) + 1);
    if !b.remaining().is_multiple_of(entry_size) {
        return Err(Error::marker(format!(
            "`TLM` carries {} entry bytes, not a multiple of its {entry_size}-byte entries",
            b.remaining()
        )));
    }

    while b.remaining() > 0 {
        let tile_index = match st {
            0 => u32::try_from(*seen).unwrap_or(u32::MAX),
            1 => u32::from(b.u8()?),
            _ => u32::from(b.u16()?),
        };
        if tile_index >= siz.num_tiles() {
            return Err(Error::marker(format!(
                "`TLM` names tile {tile_index}, but the grid holds {} tiles",
                siz.num_tiles()
            )));
        }
        let length = match sp {
            0 => u32::from(b.u16()?),
            _ => b.u32()?,
        };
        *seen += 1;
        entry(TlmEntry { tile_index, length });
    }
    Ok(())
}

/// Decode CRG — component registration (A.9.1): one `(Xcrg, Ycrg)` sub-pixel
/// offset per component, each a `u16` in units of `1/65536` of the reference-grid
/// step. The body is exactly `4 · Csiz` bytes.
///
/// The offsets are recorded, not applied. CRG is informational — it registers
/// the components for display, not for decoding — so the reconstructed samples
/// are the same with it present or absent, and the class-1 references are made
/// without resampling (issue #74). OpenJPEG reads past the body without keeping
/// the values at all; recording them is the one place this is deliberately more
/// than the oracle, so a caller that does care about registration can act on them.
fn decode_crg(mut b: Cursor<'_>, siz: &Siz) -> Result<Vec<(u16, u16)>> {
    let count = siz.components.len();
    if b.remaining() != count * 4 {
        return Err(Error::marker(format!(
            "`CRG` carries {} bytes, not the {} its {count} components need",
            b.remaining(),
            count * 4
        )));
    }
    let mut offsets = Vec::with_capacity(count);
    for _ in 0..count {
        let x = b.u16()?;
        let y = b.u16()?;
        offsets.push((x, y));
    }
    Ok(offsets)
}

/// `Pcap` bit 15, counted from the MSB: the codestream uses Part 15 (HTJ2K)
/// capabilities (ISO/IEC 15444-15 A.3.1).
const PCAP_PART15: u32 = 1 << (32 - 15);

/// Decode CAP — extended capabilities (ISO/IEC 15444-1 A.5.2): `Pcap`, then
/// one `Ccap` word for each bit `Pcap` sets, in bit order from the MSB. Bit
/// `i` (from 1 at the MSB) says the codestream uses capabilities of Part `i`.
///
/// Returns the Part 15 word when `Pcap` sets that bit. A capability of any
/// other part is `Unsupported`, as is MULTIHT (`Ccap15` bit 13), which no
/// conformance codestream sets. OpenJPEG reads no field of CAP.
fn decode_cap(mut b: Cursor<'_>) -> Result<Option<Ccap15>> {
    let len = b.remaining();
    let pcap = if len >= 4 { b.u32()? } else { 0 };
    let needed = 4 + 2 * pcap.count_ones() as usize;
    if len != needed {
        return Err(Error::marker(format!(
            "`CAP` carries {len} bytes, not the {needed} its `Pcap` needs"
        )));
    }
    if let Some(bit) = (1..=32).find(|&i| i != 15 && pcap & (1 << (32 - i)) != 0) {
        // Part 1 is the baseline and has no extended capabilities, and no
        // part past 17 exists. Such a bit names no capability this decoder
        // knows; it is still `Unsupported`, not `Marker`, since a later
        // edition may assign it.
        let message = if (2..=17).contains(&bit) {
            format!("`CAP` signals capabilities of ISO/IEC 15444-{bit}, outside the decoded subset")
        } else {
            format!(
                "`CAP` sets `Pcap` bit {bit}, counted from the MSB, which names no part \
                 of ISO/IEC 15444 with capabilities this decoder knows"
            )
        };
        return Err(Error::unsupported(message));
    }
    if pcap & PCAP_PART15 == 0 {
        return Ok(None);
    }
    // The `Ccap` words follow `Pcap`'s bits from the MSB, so `Ccap15` is the
    // first word only because every other part's bit was refused above. Once
    // a Part 2 capability is read, `Ccap2` comes before it.
    let ccap15 = Ccap15(b.u16()?);
    if ccap15.multiht() {
        return Err(Error::unsupported(
            "`CAP` signals more than one HT set per code-block (MULTIHT), outside the decoded subset",
        ));
    }
    Ok(Some(ccap15))
}

/// Decode CPF — the corresponding profile (ISO/IEC 15444-15 A.6): one or
/// more 16-bit `Pcpf` words. Kept, not checked against `Rsiz` or the
/// profile: it changes nothing about decoding, and OpenJPEG reads none of
/// it. A body that is not whole words is malformed.
fn decode_cpf(mut b: Cursor<'_>) -> Result<Cpf> {
    let len = b.remaining();
    if len == 0 || !len.is_multiple_of(2) {
        return Err(Error::marker(format!(
            "`CPF` carries {len} bytes, not one or more 16-bit `Pcpf` words"
        )));
    }
    let words = (0..len / 2).map(|_| b.u16()).collect::<Result<_>>()?;
    Ok(Cpf { words })
}

/// The one guard on which block coder a COD or COC selects, run as each is
/// read in the main header or a tile-part header ([`OverrideReader`]).
///
/// The style bits decide each tile-component's coder (ISO/IEC 15444-15
/// A.4); `CAP` does not override them. `0x40` alone selects the HT block
/// coder. `0x40` with `0x80` is MIXED: each code-block is an HT block or a
/// Part 1 block, which tier-2 tells apart. A.4 allows the Part 1 blocks
/// there neither bypass nor termination on each pass, so a MIXED style with
/// either bit is malformed. `0x80` without `0x40` is a Part 1 style with a
/// reserved bit set, and is refused as a malformed field. Because it
/// runs per segment, a cut header that already holds such a COD or COC is
/// refused, not reported as incomplete.
fn check_block_coder(coding: &Coding, origin: &str) -> Result<()> {
    use markers::code_block_style::{HT, HT_MIXED, LAZY, TERMALL};
    let style = coding.code_block_style;
    // ISO/IEC 15444-15 A.4 gives the mixed-mode bit a meaning only beside
    // the HT bit.
    if style & (HT | HT_MIXED) == HT_MIXED {
        return Err(Error::marker(format!(
            "{origin} sets reserved code-block style bit {HT_MIXED:#04X} without {HT:#04X}"
        )));
    }
    let terminating = style & (LAZY | TERMALL);
    if style & HT_MIXED != 0 && terminating != 0 {
        return Err(Error::marker(format!(
            "{origin} code-block style is MIXED with {}, which ISO/IEC 15444-15 A.4 \
             does not allow its Part 1 code-blocks",
            markers::code_block_style::describe(terminating),
        )));
    }
    Ok(())
}

/// Decode PLM — main-header packet lengths (A.7.2).
///
/// Validated for presence and otherwise skipped, exactly as OpenJPEG's
/// `opj_j2k_read_plm` does: an `Nplm`/`Iplm` chain may split across PLM
/// markers mid-entry, so per-marker structural validation would reject
/// codestreams the oracle accepts. The packets themselves are read from the
/// codestream, so nothing here is needed to decode.
fn decode_plm(mut b: Cursor<'_>) -> Result<()> {
    b.u8()?; // Zplm: this marker's position among the PLMs
    Ok(())
}

/// Decode PLT — tile-part packet lengths (A.7.3).
///
/// Each packet length is a base-128 chain of bytes, high bit meaning "another
/// byte follows". The lengths are informational and discarded; what is checked
/// is that the last chain is whole — a final byte with its continuation bit
/// set is a truncated entry. OpenJPEG rejects the same way unless every
/// payload bit of the dangling chain is zero (`opj_j2k_read_plt` tests the
/// accumulated *value* at segment end, and `0 << 7` stays 0); rejecting the
/// all-zero dangle too is stricter, the same documented stance as the TLM
/// encodings above.
fn decode_plt(mut b: Cursor<'_>) -> Result<()> {
    b.u8()?; // Zplt: this marker's position among the tile-part's PLTs
    // The chains are self-delimiting, so whole-ness is one property: the last
    // byte must not claim a continuation.
    let chains = b.take(b.remaining())?;
    if chains.last().is_some_and(|&last| last & 0x80 != 0) {
        return Err(Error::marker(
            "`PLT` ends in the middle of a packet-length entry",
        ));
    }
    Ok(())
}

/// The main header's packed packet headers (`PPM`, A.7.4), checked where
/// they are in the codestream: where each segment's `Ippm` is, in `Zppm`
/// order, and how many chunks, one per tile-part, they hold. It holds no
/// copy of them: 16 bytes for each `PPM` segment (8 on a 32-bit target),
/// at most 256 of them. A tile walk that needs a chunk's bytes reads them
/// from the codestream in turn ([`PpmChunks`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Ppm {
    /// Where each segment's `Ippm` is in the codestream, in `Zppm` order.
    segments: Vec<std::ops::Range<usize>>,
    /// The `(Nppm, Ippm)` records the joined payload holds.
    chunks: usize,
}

impl Ppm {
    /// The chunks, one per tile-part. A `PPM` present holds at least one
    /// ([`check_ppm`]), so this is 0 only where there is none.
    pub(crate) fn len(&self) -> usize {
        self.chunks
    }

    /// Whether there is no `PPM`.
    pub(crate) fn is_empty(&self) -> bool {
        self.chunks == 0
    }

    /// The chunks in turn, read from `bytes`, the codestream the main header
    /// was parsed from.
    fn reader<'a>(&'a self, bytes: &'a [u8]) -> PpmChunks<'a> {
        PpmChunks {
            joined: Joined::new(bytes, &self.segments),
        }
    }
}

/// The payloads of the `PPM` segments as one run of bytes, read in place
/// from the codestream: a chunk's bytes may continue in the next segment.
struct Joined<'a> {
    bytes: &'a [u8],
    segments: &'a [std::ops::Range<usize>],
    /// The segment the next byte is in, and how far into it.
    segment: usize,
    within: usize,
}

impl<'a> Joined<'a> {
    fn new(bytes: &'a [u8], segments: &'a [std::ops::Range<usize>]) -> Self {
        Joined {
            bytes,
            segments,
            segment: 0,
            within: 0,
        }
    }

    /// Step over the next `n` bytes, giving `piece` each run of them that
    /// lies in one segment. False where fewer than `n` are left, or a
    /// segment is not in `bytes`.
    fn take(&mut self, mut n: usize, mut piece: impl FnMut(&'a [u8])) -> bool {
        while n > 0 {
            let Some(range) = self.segments.get(self.segment) else {
                return false;
            };
            let Some(payload) = self.bytes.get(range.clone()) else {
                return false;
            };
            let here = &payload[self.within..];
            let step = here.len().min(n);
            piece(&here[..step]);
            n -= step;
            self.within += step;
            if self.within == payload.len() {
                self.segment += 1;
                self.within = 0;
            }
        }
        true
    }

    /// The next 4 bytes as a big-endian `u32`, where 4 are left.
    fn u32(&mut self) -> Option<u32> {
        let mut field = [0u8; 4];
        let mut filled = 0;
        let whole = self.take(4, |piece| {
            field[filled..filled + piece.len()].copy_from_slice(piece);
            filled += piece.len();
        });
        whole.then_some(u32::from_be_bytes(field))
    }
}

/// [`Ppm`]'s chunks in turn, read from the codestream.
pub(crate) struct PpmChunks<'a> {
    joined: Joined<'a>,
}

impl PpmChunks<'_> {
    /// Append the next chunk's bytes to `out`. [`check_ppm`] checked the
    /// records, so this fails only on a codestream other than the one the
    /// main header was parsed from, or past the last chunk.
    fn next_into(&mut self, out: &mut Vec<u8>) -> Result<()> {
        let joined = &mut self.joined;
        let read = joined
            .u32()
            .is_some_and(|nppm| joined.take(nppm as usize, |piece| out.extend_from_slice(piece)));
        if read {
            Ok(())
        } else {
            Err(Error::inconsistent(
                "a `PPM` chunk checked with the main header does not read",
            ))
        }
    }
}

/// Check the main header's packed packet headers (`PPM`, A.7.4) where they
/// are in `bytes`, and count their chunks, one per tile-part, in codestream
/// order. `markers` holds each segment's `Zppm` and where its `Ippm` is in
/// `bytes`. Nothing is copied or joined: the payloads are read in place.
///
/// Each `PPM` marker carries `Zppm` (its position) and `Ippm` (payload). Joined
/// across every marker in `Zppm` order, the payload is a run of `(Nppm, bytes)`
/// records — `Nppm` a 4-byte length, `bytes` that tile-part's packet headers —
/// one record per tile-part. The records are read across the payloads, so a
/// chunk's bytes may continue in the next segment, as
/// A.7.4 allows. A segment may end right after a whole `Nppm`, or partway
/// through a packet header: both break A.7.4's "end with a completed packet
/// header", and both are read, as OpenJPEG reads them. A segment may not end
/// inside an `Nppm` field: a continuation starts with `Ippm` bytes, so a
/// split `Nppm` is a `Marker` error. OpenJPEG's `opj_j2k_merge_ppm` refuses
/// it too. A `PPM` whose `Nppm`s are all 0 is
/// read as written, every chunk empty; OpenJPEG refuses that one, as
/// `opj_malloc(0)` returns NULL. Each chunk feeds a tile-part's
/// packet-header stream in [`walk_tiles`], the same role `PPT` plays for a
/// single tile-part. An empty chunk is still packed: the tile-part has no
/// packet header, not inline ones.
///
/// A `PPM` that carries only `Zppm` (`Lppm` 3) is refused, as OpenJPEG's
/// `opj_j2k_read_ppm` refuses it, so a `PPM` present gives at least one chunk
/// or an error. The walks key their `PPT` check on the chunks being there,
/// which is then the same as a `PPM` being present.
fn check_ppm(bytes: &[u8], mut markers: Vec<(u8, std::ops::Range<usize>)>) -> Result<Ppm> {
    if markers.is_empty() {
        return Ok(Ppm::default());
    }
    // `Zppm` orders the markers; a repeated index is a malformed main header.
    markers.sort_by_key(|(z, _)| *z);
    if markers.windows(2).any(|w| w[0].0 == w[1].0) {
        return Err(Error::codestream(
            "duplicate `PPM` index `Zppm` in the main header",
        ));
    }
    // `Lppm` is at least 4: `Zppm` and one byte of `Nppm` or `Ippm`. Judged
    // after the records below, so a fault in them is still the one reported.
    let short = markers
        .iter()
        .find(|(_, at)| at.is_empty())
        .map(|&(zppm, _)| zppm);
    // Where each segment's payload ends in the joined payload, with its
    // `Zppm`: at most 256, as the indices are distinct.
    let ends: Vec<(usize, u8)> = markers
        .iter()
        .scan(0, |end, (zppm, at)| {
            *end += at.len();
            Some((*end, *zppm))
        })
        .collect();
    let total = ends.last().map_or(0, |&(end, _)| end);
    // Reserved, not collected in place, which would keep the 24-byte slots.
    let mut segments = Vec::with_capacity(markers.len());
    segments.extend(markers.into_iter().map(|(_, at)| at));
    let runs_past = || Error::codestream("a `PPM` packet-header chunk runs past the `PPM` payload");

    let mut joined = Joined::new(bytes, &segments);
    let mut at = 0usize;
    let mut chunks = 0usize;
    while at < total {
        // A segment that ends inside the 4-byte `Nppm` field (A.7.4). Only a
        // field the joined payload holds whole: one cut short by the last
        // segment is the overrun below.
        if total - at >= 4 {
            let next = ends.partition_point(|&(end, _)| end <= at);
            if let Some(&(end, zppm)) = ends.get(next).filter(|&&(end, _)| end < at + 4) {
                return Err(Error::marker(format!(
                    "`PPM` with `Zppm` {zppm} ends {} into an `Nppm` field; an `Nppm` field may not continue in the next `PPM`",
                    count_of(end - at, "byte", "bytes")
                )));
            }
        }
        // Nppm: the byte count of this tile-part's packet headers (may be 0).
        let nppm = joined.u32().ok_or_else(runs_past)? as usize;
        at += 4;
        if nppm > total - at || !joined.take(nppm, |_| {}) {
            return Err(runs_past());
        }
        at += nppm;
        chunks += 1;
    }
    if let Some(zppm) = short {
        return Err(Error::marker(format!(
            "`PPM` with `Zppm` {zppm} carries no `Nppm` or `Ippm` byte; `Lppm` must be at least 4"
        )));
    }
    Ok(Ppm { segments, chunks })
}

/// The chunks [`check_ppm`] finds in `markers`, each given as its `Zppm` and
/// its `Ippm` bytes, read into one `Vec` each.
#[cfg(test)]
fn decode_ppm_chunks(markers: Vec<(u8, Vec<u8>)>) -> Result<Vec<Vec<u8>>> {
    let mut bytes = Vec::new();
    let markers = markers
        .into_iter()
        .map(|(zppm, payload)| {
            let at = bytes.len()..bytes.len() + payload.len();
            bytes.extend(payload);
            (zppm, at)
        })
        .collect();
    let ppm = check_ppm(&bytes, markers)?;
    let mut reader = ppm.reader(&bytes);
    (0..ppm.len())
        .map(|_| {
            let mut chunk = Vec::new();
            reader.next_into(&mut chunk).map(|()| chunk)
        })
        .collect()
}

/// Decode the quantization body shared by QCD (A.6.4) and QCC (A.6.5): style,
/// guard bits, and the per-subband (exponent, mantissa) step parameters. QCC's
/// body after `Cqcc` is a QCD body byte for byte, so `origin` only names the
/// marker for error messages — a malformed override must not report as a fault
/// in the codestream-wide default.
fn decode_quant(mut b: Cursor<'_>, origin: &str) -> Result<Qcd> {
    let sqcd = b.u8()?;
    let guard_bits = sqcd >> 5;
    let style = match sqcd & 0x1F {
        0 => QuantStyle::None,
        1 => QuantStyle::ScalarDerived,
        2 => QuantStyle::ScalarExpounded,
        other => {
            return Err(Error::marker(format!(
                "{origin} sets reserved quantization style {other}"
            )));
        }
    };

    // A step table covers at most the 3·NL + 1 subbands of a 32-level
    // decomposition (A.6.4, with NL ≤ 32 per Table A-15), so 97 entries.
    // Entries past that are kept out of the table — but still consumed — the
    // way OpenJPEG caps at J2K_MAXBANDS and decodes (verified empirically:
    // a 120-entry QCD decodes without a warning). Dropping rather than
    // rejecting also keeps a hostile 65535-byte Lqcd from inflating the
    // per-component `Qcd` clones in [`MainHeader::new`].
    const MAX_STEP_ENTRIES: usize = 3 * 32 + 1;

    let mut steps = Vec::new();
    match style {
        // No quantization (reversible): one byte per subband, high 5 bits are
        // the exponent, mantissa is 0.
        QuantStyle::None => {
            if b.remaining() == 0 {
                return Err(Error::marker(format!("{origin} carries no step entries")));
            }
            while b.remaining() > 0 {
                let v = b.u8()?;
                if steps.len() < MAX_STEP_ENTRIES {
                    steps.push((v >> 3, 0));
                }
            }
        }
        // Scalar: 16-bit per entry, high 5 bits exponent, low 11 bits mantissa.
        // Derived signals one entry (LL); expounded one per subband.
        QuantStyle::ScalarDerived | QuantStyle::ScalarExpounded => {
            if b.remaining() == 0 || !b.remaining().is_multiple_of(2) {
                return Err(Error::marker(format!("{origin} step table is truncated")));
            }
            if style == QuantStyle::ScalarDerived && b.remaining() != 2 {
                return Err(Error::marker(format!(
                    "derived {origin} must carry exactly one step entry"
                )));
            }
            while b.remaining() > 0 {
                let v = b.u16()?;
                if steps.len() < MAX_STEP_ENTRIES {
                    steps.push((((v >> 11) & 0x1F) as u8, v & 0x07FF));
                }
            }
        }
    }

    Ok(Qcd {
        style,
        guard_bits,
        steps,
    })
}

/// Read a marker segment's length field and return a [`Cursor`] over its body.
///
/// `Lmarker` (A.4) counts the two length bytes but not the two marker bytes, so
/// the body is `Lmarker - 2` bytes. A length below 2 or past the buffer end is a
/// malformed codestream.
fn segment<'a>(cur: &mut Cursor<'a>) -> Result<Cursor<'a>> {
    let len = cur.u16()? as usize;
    if len < 2 {
        return Err(Error::marker("marker segment length below 2"));
    }
    let body = cur.take(len - 2)?;
    Ok(Cursor::new(body))
}

/// Bounds-checked big-endian byte cursor, so an overrun is a typed error,
/// never a panic. Over one marker segment's body ([`Cursor::new`]) an overrun
/// is [`Error::Marker`]: the segment's length is too short for its fields.
/// Over the input or the joined `PPM` payload ([`Cursor::at`]) it is
/// [`Error::Codestream`]: the data runs out.
struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
    /// Whether `buf` is one marker segment's body.
    body: bool,
}

impl<'a> Cursor<'a> {
    /// A cursor over the body of one marker segment.
    fn new(buf: &'a [u8]) -> Self {
        Self {
            buf,
            pos: 0,
            body: true,
        }
    }

    /// A cursor over the input (or the joined `PPM` payload) starting at an
    /// absolute offset, for walking the main header or resuming a walk (e.g.
    /// tile-parts) from a position the main-header pass returned.
    fn at(buf: &'a [u8], pos: usize) -> Self {
        Self {
            buf,
            pos,
            body: false,
        }
    }

    fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.remaining() < n {
            return Err(if self.body {
                Error::marker("truncated marker segment")
            } else {
                Error::codestream("truncated marker segment")
            });
        }
        let slice = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Assert the whole segment body was consumed; a trailing remainder means
    /// the declared length and the field layout disagree.
    fn expect_consumed(&self, marker: &str) -> Result<()> {
        if self.remaining() != 0 {
            return Err(Error::marker(format!(
                "{marker} segment has {} unexpected trailing {}",
                self.remaining(),
                if self.remaining() == 1 {
                    "byte"
                } else {
                    "bytes"
                }
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests;
