//! Header reads: [`read_header`], which the crate root's
//! [`read_header_with`](crate::read_header_with) wraps, and what the
//! incremental decoder keeps between its reads of a header that is still
//! growing ([`HeaderCache`]). It also holds [`read_jp2_prefix`], which the
//! one-shot decode reads a JP2 file's header with too.

use std::collections::BTreeMap;
use std::ops::ControlFlow;
use std::sync::Arc;

use super::checks::{check_format_known, check_options, check_raw_color, check_reduction, pick};
use super::hold::{Hold, Stop};
use crate::{
    ColorOutput, ComponentInfo, DecodeOptions, Error, Header, Jp2Metadata, Result, TileGrid,
    codestream, header, jp2, samples, tier2, window,
};

/// The [`Header`] that [`read_header_with`](crate::read_header_with) returns
/// for `bytes` under `options`.
pub(crate) fn read_header(bytes: &[u8], options: &DecodeOptions) -> Result<Header> {
    read_header_kept(bytes, options, None)
}

/// [`read_header`], going on from what `kept` holds of an earlier call on
/// bytes that `bytes` extend, and keeping in it what a later call on more
/// bytes can go on from (see [`HeaderCache`]). It gives what
/// [`read_header`] gives, but that in a JP2 file the message of an
/// [`Error::Incomplete`] may name where the input cuts the main header, not
/// where the end of a shorter `jp2c` box does.
pub(crate) fn read_header_kept(
    bytes: &[u8],
    options: &DecodeOptions,
    kept: Option<&mut HeaderCache>,
) -> Result<Header> {
    read_header_from(bytes, options, kept, false)
}

/// [`read_header_kept`] for a stream that may still grow, with `strict` off.
/// It gives the header, and holds an error back, where more bytes can
/// change the error. In a JP2 file, that is an error of its boxes that more
/// bytes can replace ([`read_jp2_prefix`]), and every error of the
/// tile-parts while a box after the codestream can still turn at fault, as
/// the decode checks those boxes first. Past that, in every file shape, an
/// error the count of the tiles stops on is held as [`Hold::gives`] has
/// it: a refusal while a later tile-part can bring a fault first, and,
/// while a longer input can raise the sample limit, any stop that the count
/// under the largest such limit does not meet the same way. Past that, it
/// gives what [`read_header`] gives.
pub(crate) fn read_header_streamed(
    bytes: &[u8],
    options: &DecodeOptions,
    kept: Option<&mut HeaderCache>,
) -> Result<Header> {
    read_header_from(bytes, options, kept, true)
}

/// [`read_header_kept`], holding the errors of the tile-parts where `hold`
/// is set (see [`read_header_streamed`]).
fn read_header_from(
    bytes: &[u8],
    options: &DecodeOptions,
    kept: Option<&mut HeaderCache>,
    hold: bool,
) -> Result<Header> {
    // What is kept is not keyed on `strict`: only reads with it off keep,
    // and only those hold.
    debug_assert!(kept.is_none() || !options.strict);
    debug_assert!(!hold || !options.strict);
    check_options(options)?;
    let Some(kept) = kept else {
        return read_header_cut(bytes, options, None, None, hold);
    };
    // What an earlier call kept of a header cut short, if it holds for
    // these bytes, and kept again only while the header is cut short.
    let mut cut = kept
        .cut
        .take()
        .filter(|cut| cut.holds_for(bytes))
        .map_or_else(KeptCut::default, |cut| *cut);
    // The main header read whole, lent to the parse for the call.
    cut.whole = kept.main.take();
    let read = read_header_cut(bytes, options, Some(&mut *kept), Some(&mut cut), hold);
    kept.main = cut.whole.take();
    if matches!(read, Err(Error::Incomplete(_))) && cut.keeps() {
        cut.key(bytes);
        kept.cut = Some(Box::new(cut));
    }
    read
}

/// [`read_header_from`], going on from `cut` where an earlier call found
/// the main header cut short.
fn read_header_cut(
    bytes: &[u8],
    options: &DecodeOptions,
    mut kept: Option<&mut HeaderCache>,
    mut cut: Option<&mut KeptCut>,
    hold: bool,
) -> Result<Header> {
    let reduction = options.resolution_reduction;
    if !bytes.starts_with(&[0xFF, 0x4F]) && jp2::looks_like_jp2(bytes) {
        // Where an earlier call found the input ending before the main
        // header is whole, a call goes on from there, and gives the same
        // while it still ends there.
        if let Some(cut) = cut.as_deref_mut() {
            if let Some(ended) = cut.boxes_still_cut(bytes) {
                return Err(ended);
            }
            if let Some(ended) = cut.main_still_cut(bytes) {
                return Err(ended);
            }
        }
        let walks = kept
            .as_deref_mut()
            .map(|kept| &mut **kept.jp2.get_or_insert_default());
        // A stream that may still grow leaves out a last box of length 0,
        // whose contents grow with it.
        let prefix = match read_jp2_prefix(bytes, options, hold, !hold, cut.as_deref_mut(), walks) {
            Ok(prefix) => prefix,
            // A fault in a box before the codestream that more bytes can
            // change: the main header is not in, and may never be.
            Err(fault) if fault.open => {
                return Err(Error::incomplete(format!(
                    "the input ends inside a box of length 0 before the codestream, at \
                     fault so far: {}",
                    fault.error
                )));
            }
            Err(fault) => {
                // The input ends before the `jp2c` box: the next call walks
                // the boxes from where this one stops.
                if let Some(cut) = cut {
                    if matches!(fault.error, Error::Incomplete(_)) && cut.jp2c.is_none() {
                        cut.boxes = jp2::BoxesCut::start(bytes);
                    }
                }
                return Err(fault.error);
            }
        };
        // Where the codestream starts in the input, which keys what is kept.
        let start = prefix
            .codestream
            .as_ptr()
            .addr()
            .wrapping_sub(bytes.as_ptr().addr());
        // An error held back from the boxes comes before those of the
        // tile-parts. It is held whatever it is, a refusal more bytes lift
        // included, as a fault of a box still to come after the codestream
        // comes first.
        if let Some(held) = &prefix.held {
            if !hold {
                return Err(held.clone());
            }
        } else if !hold || prefix.hold.parse_final() {
            // Where a box after the codestream can still turn at fault, that
            // fault comes first, so every error of the tile-parts is held,
            // and they are not walked. Otherwise they are held as [`Hold`]
            // has it.
            check_geometry(
                prefix.codestream,
                &prefix.parsed,
                &prefix.selection,
                reduction,
                samples::cap(&options.sample_limit, bytes.len()),
                options.strict,
                hold.then_some(prefix.hold),
                kept.map(|kept| {
                    let main = main_key(cut.as_deref(), start, prefix.codestream, &prefix.parsed);
                    (kept, start, main)
                }),
            )?;
        }
        let area = &prefix.selection.area;
        let (width, height) = area.image_extent_at(reduction);
        let mut components = if prefix.selection.subset {
            pick(
                ComponentInfo::of_siz(area, reduction),
                &prefix.selection.order,
            )
        } else {
            prefix.plans.outputs(area, reduction)?
        };
        if let Some(srgb) = &prefix.srgb {
            srgb.describe_outputs(&mut components);
        }
        return Ok(Header {
            width,
            height,
            components,
            max_reduction: max_reduction(&prefix.parsed.header),
            quality_layers: prefix.parsed.header.cod.layers,
            image_area: header::image_area(&prefix.parsed.header.siz),
            tiles: TileGrid::of_siz(&prefix.parsed.header.siz),
            jp2: Some(prefix.metadata),
        });
    }
    check_format_known(bytes)?;
    let parsed = match cut.as_deref_mut() {
        Some(cut) => cut.parse_main(bytes, 0)?,
        None => Arc::new(codestream::parse_header(bytes)?),
    };
    let siz = &parsed.header.siz;
    // The selection's refusals come after the checks before it, as the decode
    // has them. The sample limit counts the tiles the selection reads, so it
    // is held only to a selection that is valid: a refused one is reported as
    // such, as no limit raised would help it.
    let selection = window::select(siz, options);
    if let Ok(selection) = &selection {
        samples::check_read(
            siz,
            selection,
            reduction,
            samples::cap(&options.sample_limit, bytes.len()),
        )?;
    }
    check_raw_color(options, siz.components.len())?;
    check_reduction(&parsed.header, reduction, None)?;
    let selection = selection?;
    check_geometry(
        bytes,
        &parsed,
        &selection,
        reduction,
        samples::cap(&options.sample_limit, bytes.len()),
        options.strict,
        hold.then_some(Hold::RAW),
        kept.map(|kept| (kept, 0, main_key(cut.as_deref(), 0, bytes, &parsed))),
    )?;
    let (width, height) = selection.area.image_extent_at(reduction);
    Ok(Header {
        width,
        height,
        components: pick(
            ComponentInfo::of_siz(&selection.area, reduction),
            &selection.order,
        ),
        max_reduction: max_reduction(&parsed.header),
        quality_layers: parsed.header.cod.layers,
        image_area: header::image_area(siz),
        tiles: TileGrid::of_siz(siz),
        jp2: None,
    })
}

/// The steps [`check_geometry`] takes counting tiles under the main header,
/// a step for each resolution of each tile-component, and again under the
/// tiles' own headers, where reading a header costs steps too. Past either
/// budget it leaves the rest of the tiles to the decode, which counts each
/// tile as it reads it. A tile its size admits costs nothing, so only a
/// header that declares many tiles of many components and levels gets this
/// far. Both budgets together took 63 ms for 1000 tiles of 4096 components,
/// each with a tile-part `COD`.
const GEOMETRY_STEPS: u64 = 1 << 22;

/// Hold the tiles `selection` reads to the precincts and code-blocks `cap`
/// allows a tile (see [`tier2::check_tile`]), so that
/// [`read_header_with`](crate::read_header_with) refuses a tile over a cap
/// under the main header that the decode refuses too.
///
/// Each tile is counted under the main header first, which reads nothing
/// past the first `SOT`. A tile whose size shows it within both caps is not
/// counted: it holds at most a code-block for each sample of its components
/// on the reference grid, and at most a precinct for each sample of each
/// resolution, of which the main header gives the count. Only the tiles over
/// a cap under the main header have their tile-part headers read
/// ([`Rescue`]), to count them as the decode does. The tile-parts are
/// walked once in all, as far as each tile counted needs.
///
/// The decode counts every tile it reads under the tile's own header, in
/// index order, so a tile-part `COD` or `COC` can take a lower tile over a
/// cap, and the decode refuses that tile first, as it does a tile whose
/// tile-part `COD` or `COC` gives fewer levels than the reduction takes. So
/// before a tile over a cap under the main header is counted, each lower
/// tile read since the last one counted whose own header could refuse it is
/// counted under that header too, in index order: under a reduction every
/// such tile, and otherwise each a tile-part header could take over a cap
/// (its size does not rule that out at the most resolutions a header can
/// give). Of those, a tile whose first tile-part has no `COD` or `COC` is
/// coded as the main header has it, so [`Rescue::count`] skips it unread.
/// The first tile refused is then the lowest, as in the decode. With
/// `strict` on the tiles read up to the one over a cap are looked up first,
/// as a tile read with no tile-part has the decode refuse the file before
/// it counts any. Such
/// a tile with no tile over a cap after it is left to the decode, so a file
/// with no tile over a cap under the main header is still read no further
/// than the first `SOT`. A refusal or a stop at a budget gives the decode's
/// error for the tile-parts where its parse would find one, with `strict`
/// on or off (`codestream::tile_parts_fault`, a walk that keeps no tile
/// record).
///
/// With `hold`, the read is of a stream that may still grow, and an error
/// is given only where [`Hold::gives`] gives it (see
/// [`read_header_streamed`]). Without, every error is given.
///
/// `kept` is what an earlier call on the start of the same input left, with
/// where the codestream `bytes` starts in that input and the key of its main
/// header (see [`HeaderCache`]).
#[allow(clippy::too_many_arguments)]
fn check_geometry(
    bytes: &[u8],
    parsed: &codestream::ParsedHeader,
    selection: &window::Selection,
    reduction: u8,
    cap: samples::Cap,
    strict: bool,
    hold: Option<Hold>,
    kept: Option<(&mut HeaderCache, usize, MainKey)>,
) -> Result<()> {
    let (mut cache, start, main) = match kept {
        Some((kept, start, main)) => (Some(kept), start, Some(main)),
        None => (None, 0, None),
    };
    let mut faults = Faults {
        keeps: cache.is_some(),
        closed: false,
        walk: cache
            .as_deref_mut()
            .zip(main)
            .and_then(|(cache, main)| cache.take_fault(start, main)),
    };
    let (counted, _) = count_geometry(
        bytes,
        parsed,
        selection,
        reduction,
        cap,
        strict,
        cache
            .as_deref_mut()
            .zip(main)
            .map(|(cache, main)| (cache, start, main)),
        &mut faults,
    );
    // The decode parses every tile-part before it counts any tile, whatever
    // the selection, so where the count refuses a tile or stops at a budget,
    // that parse's fault comes first.
    let checked = match settle(counted, &mut faults, bytes, parsed, strict) {
        None => Ok(()),
        Some((error, _)) if hold.is_none() => Err(error),
        Some((error, fault)) => {
            let stop = Stop {
                error,
                fault,
                closed: faults.closed,
            };
            let largest = || {
                largest_stop(
                    bytes,
                    parsed,
                    selection,
                    reduction,
                    cap,
                    strict,
                    cache
                        .as_deref_mut()
                        .zip(main)
                        .map(|(cache, main)| (cache, start, main)),
                    &mut faults,
                )
            };
            if hold.is_some_and(|hold| hold.gives(&stop, cap, largest)) {
                Err(stop.error)
            } else {
                Ok(())
            }
        }
    };
    if let (Some(cache), Some(main), Some(walk)) = (cache, main, faults.walk) {
        cache.fault = Some(Box::new(KeptFault { start, main, walk }));
    }
    checked
}

/// The error [`check_geometry`] gives for `counted`, the count's result,
/// where it holds none: the decode's fault for the tile-parts where the
/// count refuses a tile or stops at a budget, else the refusal, with
/// whether it is that fault (or another of the parse the count met), not a
/// refusal ([`Stop::fault`]). `None` where it gives none.
fn settle(
    counted: Result<bool>,
    faults: &mut Faults,
    bytes: &[u8],
    parsed: &codestream::ParsedHeader,
    strict: bool,
) -> Option<(Error, bool)> {
    match counted {
        Ok(true) => None,
        Ok(false) => faults
            .find(bytes, parsed, strict)
            .map(|fault| (fault, true)),
        Err(error @ (Error::Limit(_) | Error::InvalidOptions(_))) => Some(
            faults
                .find(bytes, parsed, strict)
                .map_or((error, false), |fault| (fault, true)),
        ),
        Err(error) => Some((error, true)),
    }
}

/// What [`settle`] gives for the count under the largest cap more bytes can
/// bring `cap` to: one at the samples the target can address.
///
/// A call that keeps keeps what it gives ([`KeptLargest`]), for the
/// codestream, main header, selected area and reduction. That key holds the
/// bytes of the codestream too: the codestream's start in an input that
/// only grows, and where its tile-parts close at an `EOC`, or, until they
/// do, its length ([`Extent`]). So where the codestream is closed, in a raw
/// codestream as in a JP2 file, the count runs once, whatever bytes follow
/// the `EOC`. A count that passed on the main header alone, with no tile
/// read over a cap under it, read no tile-part, so it is kept for any
/// extent and runs once while the codestream grows. It is looked up before
/// the walk to the codestream's end, so the calls after it skip that walk.
/// Where it reads the tile-parts of a codestream that grows, it runs at
/// each call, going on from what the last call kept of it
/// ([`HeaderCache::kept`]), as the count under the cap of the bytes so far
/// does: what it keeps does not depend on the cap. It runs under the same
/// budgets as that count.
#[allow(clippy::too_many_arguments)]
fn largest_stop(
    bytes: &[u8],
    parsed: &codestream::ParsedHeader,
    selection: &window::Selection,
    reduction: u8,
    cap: samples::Cap,
    strict: bool,
    kept: Option<(&mut HeaderCache, usize, MainKey)>,
    faults: &mut Faults,
) -> Option<Error> {
    // `KeptLargest` is not keyed on `strict`: only reads with it off keep.
    debug_assert!(kept.is_none() || !strict);
    let mut kept = kept;
    let mut key = kept.as_ref().map(|(_, start, main)| KeptLargest {
        start: *start,
        extent: None,
        main: *main,
        area: selection.area.image_rect(),
        reduction,
        stop: None,
    });
    // A count that passed on the main header alone is reused before the
    // walk to the codestream's end, which it does not depend on. Any other
    // is reused only for the same extent.
    if let (Some((cache, start, _)), Some(key)) = (kept.as_mut(), key.as_mut()) {
        let reused = |cache: &HeaderCache, key: &KeptLargest| {
            cache
                .largest
                .as_deref()
                .filter(|kept| kept.is_for(key))
                .map(|kept| kept.stop.clone())
        };
        if let Some(stop) = reused(cache, key) {
            return stop;
        }
        key.extent = Some(cache.extent(*start, bytes, parsed.main_header_len()));
        if let Some(stop) = reused(cache, key) {
            return stop;
        }
    }
    #[cfg(test)]
    LARGEST_COUNTS.with(|counts| counts.set(counts.get() + 1));
    let largest = samples::Cap {
        allowed: samples::ADDRESSABLE_SAMPLES,
        ..cap
    };
    let (Some((cache, start, main)), Some(key)) = (kept, key) else {
        let (counted, _) = count_geometry(
            bytes, parsed, selection, reduction, largest, strict, None, faults,
        );
        return settle(counted, faults, bytes, parsed, strict).map(|(stop, _)| stop);
    };
    // What the count keeps holds for any cap, so it goes on from what the
    // count under the cap of the bytes so far kept, and keeps for it.
    let (counted, main_alone) = count_geometry(
        bytes,
        parsed,
        selection,
        reduction,
        largest,
        strict,
        Some((&mut *cache, start, main)),
        faults,
    );
    let stop = settle(counted, faults, bytes, parsed, strict).map(|(stop, _)| stop);
    cache.largest = Some(Box::new(KeptLargest {
        stop: stop.clone(),
        extent: if main_alone { None } else { key.extent },
        ..key
    }));
    stop
}

#[cfg(test)]
thread_local! {
    /// The counts [`largest_stop`] has run on this thread.
    static LARGEST_COUNTS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The walk of the tile-parts for the decode's error for them
/// (`codestream::tile_parts_fault`): from the start, or, for a call that
/// keeps, from where the last such call left it on the start of the same
/// input (`codestream::tile_parts_fault_kept`).
#[derive(Default)]
struct Faults {
    /// Whether the call keeps.
    keeps: bool,
    /// Whether the last [`find`](Self::find) found no fault and the walk
    /// closed ([`codestream::Codestream::closed`]).
    closed: bool,
    walk: Option<codestream::KeptWalk>,
}

impl Faults {
    /// The error of the decode's parse of the tile-parts of `bytes`, with
    /// `strict` as given, or `None` if it finds none.
    fn find(
        &mut self,
        bytes: &[u8],
        parsed: &codestream::ParsedHeader,
        strict: bool,
    ) -> Option<Error> {
        let walked = if self.keeps {
            codestream::tile_parts_walk_kept(bytes, parsed, strict, &mut self.walk)
        } else {
            codestream::tile_parts_walk(bytes, parsed, strict)
        };
        self.closed = matches!(walked, Ok(true));
        walked.err()
    }
}

/// The count of [`check_geometry`], before a refusal or a stop at a budget
/// meets the decode's parse of the tile-parts. `Ok(false)` means the count
/// stopped at a budget, leaving the tiles past it to the decode. `faults`
/// is the walk for the decode's error for the tile-parts, which a tile
/// counted can need.
///
/// With the count, whether it passed on the main header alone: no tile
/// read is over a cap under the main header, and only past such a tile
/// does the count read the tile-parts. Such a count then passes on any
/// input with the same main header, selection, reduction and cap, whatever
/// follows the main header ([`KeptLargest::extent`]).
#[allow(clippy::too_many_arguments)]
fn count_geometry(
    bytes: &[u8],
    parsed: &codestream::ParsedHeader,
    selection: &window::Selection,
    reduction: u8,
    cap: samples::Cap,
    strict: bool,
    kept: Option<(&mut HeaderCache, usize, MainKey)>,
    faults: &mut Faults,
) -> (Result<bool>, bool) {
    let header = &parsed.header;
    let siz = &header.siz;
    let components = siz.components.len() as u64;
    let main_resolutions = resolutions(header);
    // The most resolutions a tile-part header can give a tile: 32 levels in
    // each component.
    let most_resolutions = components.saturating_mul(33);
    // What an earlier call kept, if it was kept for this codestream, main
    // header, selected area and reduction.
    let area = selection.area.image_rect();
    let (mut kept, start, main) = match kept {
        Some((kept, start, main)) => (Some(kept), start, Some(main)),
        None => (None, 0, None),
    };
    let mut earlier = kept
        .as_deref_mut()
        .zip(main)
        .and_then(|(kept, main)| kept.take(start, bytes.len(), main, area, reduction));
    // The tiles read depend on the area alone, so those kept are reused.
    let reads = match &mut earlier {
        Some(earlier) => std::mem::take(&mut earlier.reads),
        None => selection.tiles(siz),
    };
    // For a tile read, whether its size shows it within both caps under the
    // main header, and whether its own header could refuse it: take it over
    // a cap (its size does not show it within them under any header) or,
    // under a reduction, have too few levels for it.
    let fits = |index: u32| {
        if reads.get(index as usize) != Some(&true) {
            return None;
        }
        let rect = siz.tile_rect(index)?;
        let (w, h) = (u64::from(rect.x1 - rect.x0), u64::from(rect.y1 - rect.y0));
        // A component's tile-component is at most w x h, and its resolution
        // at level s at most (w / 2^s + 1) x (h / 2^s + 1), so its
        // resolutions together hold at most 2wh + 2(w + h) samples and one
        // for each resolution.
        let blocks = components.saturating_mul(w.saturating_mul(h));
        let samples = blocks
            .saturating_mul(2)
            .saturating_add(components.saturating_mul(2 * (w + h)));
        let under = |resolutions: u64| {
            blocks <= cap.tile_blocks()
                && samples.saturating_add(resolutions) <= cap.tile_precincts()
        };
        Some((
            under(main_resolutions),
            reduction > 0 || !under(most_resolutions),
        ))
    };
    let mut counts = match &mut earlier {
        Some(earlier) => Some(std::mem::take(&mut earlier.counts)),
        None => kept.is_some().then(BTreeMap::new),
    };
    let mut rescue = Rescue {
        bytes,
        parsed,
        reads: &reads,
        reduction,
        cap,
        strict,
        empty: siz.empty_tiles(),
        walk: earlier.as_mut().and_then(|earlier| earlier.walk.take()),
        begun: false,
        known: match &mut earlier {
            Some(earlier) => Some(std::mem::take(&mut earlier.known)),
            None => kept.is_some().then(BTreeMap::new),
        },
        steps: 0,
        fault_free: false,
        faults: std::mem::take(faults),
    };
    // Whether a tile read is over a cap under the main header.
    let mut over_main = false;
    let mut count = || {
        let mut steps = 0u64;
        // The lowest tile read since the last one counted whose own header
        // could refuse it.
        let mut pending: Option<u32> = None;
        for index in 0..reads.len() as u32 {
            let Some((main_fits, may_refuse)) = fits(index) else {
                continue;
            };
            if !may_refuse {
                continue;
            }
            let over = if main_fits {
                None
            } else {
                steps = steps.saturating_add(main_resolutions);
                if steps > GEOMETRY_STEPS {
                    return Ok(false);
                }
                over_under_main(header, index, cap, counts.as_mut())
            };
            let Some(over) = over else {
                pending.get_or_insert(index);
                continue;
            };
            over_main = true;
            // The decode counts the lower tiles under their own headers
            // first, and with `strict` on it refuses a file with a tile read
            // missing before it counts any tile, so the tiles read up to the
            // one over a cap are looked up first: that tile, which walks the
            // tile-parts as far as it, then the lower ones the walk has
            // passed.
            if let Some(lowest) = pending.take() {
                rescue.begin(lowest as usize);
                if strict
                    && (lowest..=index).rev().any(|tile| {
                        fits(tile).is_some()
                            && !rescue.empty.holds_no_sample(tile)
                            && rescue.find(tile).is_none()
                    })
                {
                    return Err(rescue
                        .walk_fault()
                        .unwrap_or_else(|| over.error(index, cap)));
                }
                for lower in lowest..index {
                    let counted = fits(lower).is_some_and(|(_, may_refuse)| may_refuse);
                    if counted && !rescue.count(lower, None)? {
                        return Ok(false);
                    }
                }
            }
            if !rescue.count(index, Some(over))? {
                return Ok(false);
            }
        }
        Ok(true)
    };
    let counted = count();
    let main_alone = matches!(counted, Ok(true)) && !over_main;
    *faults = std::mem::take(&mut rescue.faults);
    if let (Some(kept), Some(main)) = (kept, main) {
        let (walk, known) = (rescue.walk, rescue.known);
        let (counts, known) = (counts.unwrap_or_default(), known.unwrap_or_default());
        // Nothing is kept for a file with no walk and no count: the next
        // call has nothing to go on from. (`known` is filled only by a walk
        // or a count, so its clause is a guard.)
        if walk.is_some() || !counts.is_empty() || !known.is_empty() {
            kept.keep(Box::new(Kept {
                start,
                len: bytes.len(),
                main,
                area,
                reads,
                reduction,
                walk,
                counts,
                known,
            }));
        }
    }
    (counted, main_alone)
}

/// Whether tile `index` is over a cap under the main header, as
/// [`tier2::check_tile`] has it, with the [`tier2::tile_counts`] of the
/// tiles already counted taken from `counts`, and this tile's added to it.
fn over_under_main(
    header: &codestream::MainHeader,
    index: u32,
    cap: samples::Cap,
    counts: Option<&mut BTreeMap<u32, (u64, u64)>>,
) -> Option<Over> {
    let refusal = |error: Error| matches!(error, Error::Limit(_)).then_some(Over::Refused(error));
    let Some(counts) = counts else {
        return tier2::check_tile(header, index, cap)
            .err()
            .and_then(refusal);
    };
    let known = match counts.get(&index) {
        Some(&known) => known,
        None => match tier2::tile_counts(header, index) {
            Ok(known) => *counts.entry(index).or_insert(known),
            Err(error) => return refusal(error),
        },
    };
    (!tier2::within_caps(known, cap)).then_some(Over::Counts(known))
}

/// A tile over a cap under the main header: the refusal, or the tile's
/// counts there, from which [`error`](Self::error) makes it only when it is
/// needed, as a call on the bytes fed so far counts the same tiles again.
enum Over {
    Refused(Error),
    Counts((u64, u64)),
}

impl Over {
    /// The refusal of tile `index` under `cap`, the error
    /// [`tier2::check_tile`] gives.
    fn error(self, index: u32, cap: samples::Cap) -> Error {
        match self {
            Over::Refused(error) => error,
            Over::Counts(counts) => tier2::check_counts(index, counts, cap)
                .err()
                .unwrap_or_else(|| Error::inconsistent(format!("tile {index} is within the caps"))),
        }
    }
}

/// What [`IncrementalDecoder::header`](crate::IncrementalDecoder::header)
/// keeps between its calls, so that each goes on from where the last one
/// stopped instead of reading the bytes fed again from the start: the walk
/// of the tile-parts, with where it found the first tile-part of each tile
/// the selection reads, the precincts and code-blocks of each tile counted
/// under the main header, and what the count read of each tile-part that
/// is whole in the input ([`Own`]), and, apart, the walk for the decode's
/// error for the tile-parts ([`Faults`]), where a header cut short
/// stopped ([`KeptCut`]), the main header once it is whole ([`KeptMain`]),
/// the walk to where the codestream ends that keys the count under the
/// largest cap ([`KeptEnd`]), and in a JP2 file the walks past the boxes
/// before the codestream ([`jp2::Walks`]). The bytes fed only grow, so
/// what a call found in them stays so, and a call gives what a read from
/// the start gives. That holds for every field here: any future way to
/// truncate, reset or rewrite the bytes fed must clear the whole cache.
///
/// # Key rules
///
/// Each part is kept under its own key: the inputs it depends on and no
/// more, so a call drops a part only when one of those changed. A part keyed
/// `<=` on length goes on in a longer input, because the bytes only grow. A
/// part keyed `==` on length or [`Extent`] gives what a longer input can
/// change, so it is reused only on the same bytes it read.
///
/// | Part | Key | Why |
/// | --- | --- | --- |
/// | [`Kept`] | codestream start, main header ([`MainKey`]), area and reduction `==`; length `<=` | The tile-part walk and the counts depend on the selection and extend over more bytes. |
/// | [`KeptFault`] | codestream start and main header `==` | The error for the tile-parts does not depend on the selection or the reduction. The walk checks itself that the input has not shrunk. |
/// | [`KeptLargest`] | start, main header, area, reduction and [`Extent`] `==`; no extent for a count that passed on the main header alone | The count under the largest cap reads up to the codestream's end, so it holds for a codestream that closed at the same `EOC`. One that grows has another extent at each call and does not reuse it, unless the count read no tile-part: then it holds for any bytes after the main header. |
/// | [`KeptEnd`] | start and first `SOT` `==`; length `<=` | The walk that finds where the codestream ends goes on over the bytes fed since. It gives the [`Extent`] that keys [`KeptLargest`]. |
/// | [`KeptCut`] | length `<=`, and a sample hash of the prefix in a debug build; the parse of the main header also keyed on the codestream start | The parse read only bytes that a longer input keeps unchanged, so it goes on from where it stopped. `parse_main` also re-checks that the kept parse is no longer than the codestream. |
/// | [`KeptMain`] | codestream start `==`; codestream length `<=`; a sample hash of the main header's bytes `==` | The parse reads nothing past the first `SOT`, so a codestream at the same start that extends the one parsed holds the same main header. A main header refused once whole is kept the same way, as its error. The sample costs the same for any header. It carries the [`MainKey`] hashed once, which keys the parts above. |
/// | [`jp2::Walks`] | start of the `jp2c` box's contents `==`; length `<=` | The walks read only bytes before the end of the input they were taken on. The `packets_end_at` probe is keyed on the slice length `==` and the packet work limit, the one option it depends on. |
/// | `jp2::AfterWalk` (in [`jp2::Walks`]) | start of the walk, and the report and check flags `==`; position within the input; not lent out | A box read whole by its length reads the same in a longer input, so the walk goes on past it. A box of length 0 or one cut short is never kept past. |
/// | `jp2::after::OpenRead` (in `jp2::AfterWalk`) | the box's start from the walk's start and its type `==`; length of its contents `<=`; dropped with the walk | The box has length 0, so it runs to the end of the input, and a longer input holds the same box with more bytes. A `jp2h` read whole up to a child reads the same there, and a `colr`, `pclr`, `cmap` or `cdef` that passed passes with any bytes appended. |
/// | `jp2::Lists` (in `jp2::AfterWalk`) | dropped with the walk; how many boxes before the codestream and how many of the walk's records it holds `==` | The bytes fed only grow and the walk is kept for one start, so a longer input holds the same boxes before the codestream, the same header and the same boxes after it up to where the walk stood. Each call reads the records the walk made since, and the walk lets go of those the lists hold. A box of length 0 runs to the end of the input, so the header leaves it out and it is never kept. A debug build checks each payload it copies against the input. |
/// | `jp2::Walks::before` (in [`jp2::Walks`]) | start of the `jp2c` box's contents `==`; length `<=`; dropped with the walks | The lists as the boxes before the codestream left them, with the `ftyp` (`file_type`), the `colr` payloads and the palette, `cmap` and `cdef` (`layout`): those boxes are fixed once the `jp2c` box is found. The first read whose palette, `cmap` and `cdef` pass builds them (`jp2::box_layout`), so a file at fault there keeps none. A read that ends in an error more bytes cannot lift, before the metadata, lets go of them (`jp2::Walks::release_lists`), unless boxes after the codestream are in the lists: every later read gives that error again before the metadata. A refusal of the options or a limit, a fixed limit included, keeps them, as a later read can lift it. The metadata refuses a read that finds neither these lists nor the boxes as `Error::Inconsistent` (`jp2::read_before`), which no read reaches. A walk after the codestream that starts again, as each call does while the codestream's end is not found, starts its lists from a clone of these, which shares them, so it reads only the boxes after the codestream. A later read takes what the walk read (`jp2::Walks::walked`) and records none of these boxes, so the `colr` list here is the one copy kept. |
/// | `jp2::Walks::walked` (in [`jp2::Walks`]) | offset of the `jp2c` box header `==`, with a `jp2c` box there; start of its contents `==`; length `<=`; a sample hash of the bytes before the box `==`; dropped with the walks | The bytes before the `jp2c` box are fixed once it is found, so what the walk read of them (the `ftyp` and `ihdr` fields, the `colr` scan, how many boxes the metadata reports) or the fault it found there is kept, and a later call takes it in place of walking those boxes again. What the walk read is taken with the records of `jp2::Walks::header`, which are kept with it, whether or not the lists of `jp2::Walks::before` are held, and the checks after the walk run on it as on a walk, in the same order; a fault the walk found is given again without them. The lists are not held where the palette, `cmap` or `cdef` is at fault, or after a read let them go; in both cases the read gives its error again before anything needs them. A fault of the palette, `cmap` or `cdef` the first read of the layout found (`layout_fault`) is kept with it. What the walk read depends only on the bytes before the box and on the `jp2c` box there, which the type and the sample cover; the offset, start and length checks are defense in depth, as for `KeptMain`, which the bytes only growing makes unreachable. The sample catches another input of the same layout in a test, not a hostile one: like every part here, it relies on the bytes only growing. |
/// | `jp2::Walks::header` (in [`jp2::Walks`]) | start of the `jp2c` box's contents `==`; length `<=`; dropped with the walks | The records of the header boxes other than `colr` in each `jp2h` and misplaced after the first, as a type and a range of the input each, which borrow nothing. The boxes before the codestream are fixed once the `jp2c` box is found, so a later call shares these records with what the walk read (`jp2::Walks::walked`) in place of making new ones. A walk of those boxes for another input of the same `jp2c` start, which only a test makes, checks them and shares these records. Records past the end of the input are refused as `Error::Inconsistent`. |
/// | `jp2::IccMemo` (in [`jp2::Walks`]) | the ICC profile's bytes `==`; the form read (gray or RGB) and the transform's format `==` | Reading a profile's curves and building a transform depend on the profile and the format alone. The checks that depend on the options run on each plan. A plan of another profile drops what is held. |
///
/// [`KeptMain`] checks a sample of the main header's bytes, and [`KeptCut`]
/// checks the prefix it was kept for in a debug build, but neither makes a
/// cache safe to reuse over other bytes. The parts keyed on [`MainKey`] take
/// it from the kept parse, and no call hashes the main header again. The
/// cache is kept for one codestream, main header, selection and reduction; a
/// call that reads another, as after a change of region, starts again.
///
/// # Memory
///
/// The parts hold, as the `IncrementalDecoder::header` rustdoc,
/// `SECURITY.md` and `docs/resource-bounds.md` state them:
///
/// - [`KeptCut`]: what the main header's segments read so far set, about
///   13 MB at most;
/// - [`KeptMain`]: the parsed main header, about 80 bytes for each
///   component plus the steps and precinct sizes of its overrides (8.7 MB
///   for 16384 components each with a `COC` of 33 precinct sizes, a 97-step
///   `QCC` and an `RGN`), and 16 bytes for each `PPM` segment, at most 256:
///   none of the `PPM` data ([`codestream::Ppm`]). For a main header
///   refused once whole, its error;
/// - [`Kept`], [`KeptLargest`] and [`KeptEnd`]: about 140 bytes for each
///   tile counted under its own header and up to 9 bytes for each other tile,
///   plus a few hundred bytes;
/// - [`KeptFault`]: the walk's heap, up to 14 bytes a tile of the grid, and
///   the coding of each tile that later tile-parts restate with headers
///   that differ;
/// - [`jp2::Walks`]: 2656 bytes and up to five error messages, a 184-byte
///   record of the walk before the codestream (`jp2::Walks::walked`), and a
///   24-byte record for each box after the codestream that the metadata
///   reports, in a list that grows by doubling, until the lists below hold
///   the box. Of the header boxes before the codestream (`bpcc`, `pclr`,
///   `cmap`, `cdef` in or after `jp2h`, and `res ` in it; a `colr` is held
///   only in the `colr` list of `jp2::Walks::before`), a
///   24-byte record each, in blocks of 64 that never move once full
///   (`jp2::Walks::header`). Of any other box it holds nothing but, for a last
///   box of length 0, a fixed record of where its read stopped
///   (`jp2::after::OpenRead`), 152 of those 2656 bytes. Under
///   `ColorOutput::Srgb` with an ICC profile, it also holds what the plan
///   read of the profile and built from it (`jp2::IccMemo`): the curves
///   read and a transform for each output format, at most three, of 50 to
///   400 KB each, and a 768-byte table for a gray one;
/// - `jp2::Lists` (in `jp2::AfterWalk`): the reported boxes, each an entry
///   of 24 bytes (40 for a `uuid`, 56 for a `uinf`; on a 32-bit target 20, and
///   36 for both) and, for a payload of over 15 bytes, its bytes in a chunk
///   shared with the payloads read in the same call, behind a 16-byte header
///   (8 on a 32-bit target). So about 3 bytes at most for each byte of those
///   boxes fed, whatever the pieces: a million 8-byte `xml ` boxes keep 25.8
///   MB, 3.1 bytes for each byte of them, and a million of 9 bytes 2.7, fed 4
///   KiB or one box at a time. The first `rreq` is an entry of 32 bytes for
///   each standard feature and 40 for each vendor feature (24 and 36 on a
///   32-bit target), with its masks held as payloads are: at most about
///   4.6 MiB more. Once a `jp2c` box is found, the boxes before it are
///   fixed, so the lists also keep what the header builds of them: the
///   `ftyp` as a `FileType`, and the palette, its `cmap` and the `cdef`
///   (`jp2::BoxLayout`), 4 bytes for each entry of a palette column (at
///   most about 1 MiB), 10 for each `cdef` entry. `jp2::Walks::before`
///   shares all of these with the lists, so it holds no heap of its own.
#[derive(Default)]
pub(crate) struct HeaderCache {
    /// Boxed, so a decoder with nothing kept holds a pointer.
    kept: Option<Box<Kept>>,
    /// The walk for the decode's error for the tile-parts, which does not
    /// depend on the selection or the reduction, so it is kept apart.
    fault: Option<Box<KeptFault>>,
    /// What the count under the largest cap gave ([`largest_stop`]).
    largest: Option<Box<KeptLargest>>,
    /// Where the walk that finds where the codestream ends stopped, for
    /// the key of [`largest`](Self::largest) ([`Extent`]).
    end: Option<Box<KeptEnd>>,
    /// In a JP2 file, where the walks past the boxes before the
    /// codestream stopped ([`jp2::Walks`]). They depend on no option but
    /// the packet work limit, which keys what depends on it, so a change of
    /// options keeps them.
    jp2: Option<Box<jp2::Walks>>,
    /// Where the last call stopped, if it found the main header cut short.
    /// It depends on no option, so a change of options keeps it.
    cut: Option<Box<KeptCut>>,
    /// The main header, once a call has read it whole ([`KeptMain`]). It
    /// depends on no option, so a change of options keeps it.
    main: Option<Box<KeptMain>>,
}

/// What a header read that found the input ending before the main header
/// is whole keeps, so that the next read goes on from there instead of from
/// the start: where the walk of a JP2 file's boxes before the codestream
/// stopped ([`jp2::BoxesCut`]), or where the parse of the main header
/// stopped ([`codestream::MainCut`]). A read on more bytes then reads each
/// box and marker segment once over the reads, and gives what a read from
/// the start gives. It is kept only while the reads find the main header
/// cut short: the first read that gives anything else drops it. Where the
/// `jp2c` box ends inside its own main header and no byte after it can
/// change the codestream, it keeps that error instead ([`Self::ended`]),
/// and until the bytes fed show whether that is so, the error with where
/// the walk that finds where the codestream ends stopped
/// ([`Self::unended`]).
#[derive(Default)]
pub(crate) struct KeptCut {
    /// The bytes of the input when it was kept.
    len: usize,
    /// In a JP2 file, where the walk of the boxes before the codestream
    /// stopped.
    boxes: Option<jp2::BoxesCut>,
    /// In a JP2 file, where the codestream starts, once a read has read the
    /// boxes before it and they pass. More bytes change neither.
    jp2c: Option<usize>,
    /// Where the parse of the main header stopped, for the codestream that
    /// starts at `.0` in the input.
    main: Option<(usize, Box<codestream::MainCut>)>,
    /// In a JP2 file whose codestream no appended byte changes
    /// (`jp2::AfterBoxes::Final`), and whose main header that
    /// codestream, the `jp2c` box's payload, cuts short, the error every
    /// read of more bytes gives: the boxes before the codestream, the box
    /// and its payload are all in and do not change.
    ended: Option<Error>,
    /// In a JP2 file whose `jp2c` box ends inside its own main header and
    /// within the input, where the walk that finds where the codestream ends
    /// stopped ([`jp2::Jp2File::end_walk`]), and the error the read gave.
    /// While that walk, gone on with on more bytes, finds no end or fault,
    /// the codestream is the box's payload, and every read gives that error
    /// (see [`Self::main_still_cut`]).
    unended: Option<(jp2::EndWalk, Error)>,
    /// A hash of a sample of the input when it was kept ([`sample_hash`]),
    /// to check in a debug build that a no shorter input still starts with
    /// it.
    #[cfg(debug_assertions)]
    prefix: u64,
    /// [`HeaderCache::main`], lent to [`Self::parse_main`] for the length
    /// of a read, and handed back whatever the read gives. It is not what
    /// [`Self::keeps`] counts.
    whole: Option<Box<KeptMain>>,
}

/// [`HeaderCache::main`]: a main header a read found whole, for the
/// codestream at `start` of the input, and the key of it. The parse reads
/// nothing past the first `SOT`, and the bytes fed only grow (see
/// [`HeaderCache`]), so the codestream at the same start in an input no
/// shorter holds the same main header, and a later call shares it instead
/// of parsing it, or hashing it for its key, again. A main header the walk
/// ran through to `SOT` and the parse refused is kept the same way, as its
/// error, which a later call gives again. It holds no copy of the `PPM`
/// data ([`codestream::Ppm`]).
struct KeptMain {
    /// Where the codestream starts in the input.
    start: usize,
    /// The bytes of the codestream the parse had.
    len: usize,
    key: MainKey,
    /// The parse, or the error of a main header read whole.
    parsed: Result<Arc<codestream::ParsedHeader>>,
    /// A hash of a sample of the main header's bytes ([`sample_hash`]), to
    /// check that a codestream it is shared for starts with them.
    sample: u64,
}

impl KeptMain {
    /// Keep `parsed`, what the parse of the main header of `codestream`,
    /// the first `main` bytes of it, gave. `codestream` starts at `start` of
    /// the input.
    fn of(
        codestream: &[u8],
        start: usize,
        main: usize,
        parsed: Result<Arc<codestream::ParsedHeader>>,
    ) -> Self {
        let main = &codestream[..main.min(codestream.len())];
        KeptMain {
            start,
            len: codestream.len(),
            key: MainKey::over(main),
            sample: sample_hash(main),
            parsed,
        }
    }

    /// Whether this holds for `codestream`, which starts at `start` of the
    /// input: it starts there too, is no shorter than the one parsed, and
    /// its main header's bytes hash the same at both ends ([`sample_hash`]).
    /// That is enough only because the bytes fed only grow (see
    /// [`HeaderCache`]). The sample costs the same for any main header, and
    /// is a cheap defense against a read of another input on the same cache,
    /// as [`MainKey`]'s hash was where each call hashed the whole header.
    fn holds_for(&self, start: usize, codestream: &[u8]) -> bool {
        let holds = self.start == start
            && self.len <= codestream.len()
            && codestream
                .get(..self.key.len)
                .is_some_and(|main| sample_hash(main) == self.sample);
        // The whole hash, in a debug build: a change between the sampled
        // ends is a caller that rewrote the bytes fed.
        debug_assert!(
            !holds || MainKey::over(&codestream[..self.key.len]) == self.key,
            "bytes fed changed under the kept main header"
        );
        holds
    }
}

/// The key of `parsed`, the main header of `codestream`, which starts at
/// `start` of the input: the one kept with it where `cut` lends it
/// ([`KeptMain`]), else its hash.
fn main_key(
    cut: Option<&KeptCut>,
    start: usize,
    codestream: &[u8],
    parsed: &codestream::ParsedHeader,
) -> MainKey {
    cut.and_then(|cut| cut.whole.as_deref())
        .filter(|whole| {
            whole.start == start
                && (whole.parsed.as_ref()).is_ok_and(|kept| std::ptr::eq(&**kept, parsed))
        })
        .map_or_else(|| MainKey::of(codestream, parsed), |whole| whole.key)
}

/// How many bytes [`sample_hash`] takes from each end of its input.
const SAMPLE: usize = 4096;

#[cfg(test)]
thread_local! {
    /// The bytes [`sample_hash`] has hashed on this thread.
    static HASHED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// A hash of the length of `bytes` and its first and last [`SAMPLE`] bytes
/// (all of it if it is no longer than twice that), for the debug check of
/// [`KeptCut`] and the check of [`KeptMain`]. It costs the same for any
/// length, so a call is no dearer as the input grows. It is a sample, so a
/// probabilistic tripwire: a change between the two ends goes unseen.
pub(crate) fn sample_hash(bytes: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let (head, tail) = if bytes.len() <= 2 * SAMPLE {
        (bytes, &bytes[..0])
    } else {
        (&bytes[..SAMPLE], &bytes[bytes.len() - SAMPLE..])
    };
    #[cfg(test)]
    HASHED.with(|hashed| hashed.set(hashed.get() + (head.len() + tail.len()) as u64));
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.len().hash(&mut hasher);
    head.hash(&mut hasher);
    tail.hash(&mut hasher);
    hasher.finish()
}

impl KeptCut {
    /// Key what is kept on `bytes`, the input it was kept for.
    fn key(&mut self, bytes: &[u8]) {
        self.len = bytes.len();
        #[cfg(debug_assertions)]
        {
            self.prefix = sample_hash(bytes);
        }
    }

    /// Whether what is kept holds for `bytes`: they are no shorter than the
    /// input it was kept for. That is enough only because the bytes fed
    /// only grow (see [`HeaderCache`]): a no shorter input extends the one
    /// it was kept for. A debug build checks a sample of it ([`sample_hash`])
    /// and panics if that changed.
    fn holds_for(&self, bytes: &[u8]) -> bool {
        let holds = bytes.len() >= self.len;
        #[cfg(debug_assertions)]
        debug_assert!(
            !holds || sample_hash(&bytes[..self.len]) == self.prefix,
            "the bytes fed changed under the kept cut: they must only grow"
        );
        holds
    }

    /// Whether there is anything to go on from.
    fn keeps(&self) -> bool {
        self.boxes.is_some()
            || self.main.is_some()
            || self.ended.is_some()
            || self.unended.is_some()
    }

    /// The error a read of `bytes` gives where the walk of the boxes before
    /// the codestream still ends before the `jp2c` box, going on from where
    /// it stopped. `None` where there is no such walk or the read may give
    /// anything else, which drops the walk.
    fn boxes_still_cut(&mut self, bytes: &[u8]) -> Option<Error> {
        let ended = self.boxes.as_mut()?.resume(bytes);
        if ended.is_none() {
            self.boxes = None;
        }
        ended
    }

    /// The error a read of the JP2 file `bytes` gives where the main header
    /// is still cut short, going on from where its parse stopped. `None`
    /// where there is no such parse or the main header may be whole, which
    /// drops the parse.
    ///
    /// The boxes before the codestream passed, and more bytes do not change
    /// them. The codestream the read parses starts where the parse kept
    /// started, and runs at most to the end of the input, so where the
    /// input still ends inside the main header, so does the codestream: a
    /// main header the input cuts short is cut short in any shorter input.
    ///
    /// Where the `jp2c` box ends inside its main header, the parse here runs
    /// on past the box, as the codestream does where the bytes after the box
    /// go on with the header. Once they do not, this gives `None`, and the
    /// read from the start finds the codestream fixed to the box's payload
    /// and keeps its error in [`Self::ended`], which every later call gives.
    ///
    /// Until then, where that read found the `jp2c` box whole and the walk
    /// that finds where the codestream ends cut short, it keeps where that
    /// walk stopped and its error in [`Self::unended`]. A later call goes on
    /// with the walk from there, over the bytes fed since, and gives that
    /// error while the walk still finds no end or fault: the codestream is
    /// then still the box's payload, which is whole and does not change
    /// ([`jp2::Jp2File::end_walk`]), and the boxes before it do not either,
    /// so a read from the start gives the same error. Nothing past the box
    /// is read but by that walk, so the error does not depend on what the
    /// bytes after the box hold, and the walk reads each of them once over
    /// the calls. Where it finds an end or a fault, it is let go and the
    /// call reads from the start.
    fn main_still_cut(&mut self, bytes: &[u8]) -> Option<Error> {
        if let Some(ended) = &self.ended {
            return Some(ended.clone());
        }
        let start = self.jp2c?;
        if let Some((walk, error)) = &mut self.unended {
            if walk.still_cut(bytes.get(start..)?) {
                return Some(error.clone());
            }
            self.unended = None;
        }
        let (at, main) = self.main.take()?;
        let tail = bytes.get(start..).filter(|_| at == start)?;
        match codestream::parse_header_resumed(tail, Some(main)) {
            Err((error @ Error::Incomplete(_), Some(main), _)) => {
                self.main = Some((start, main));
                Some(error)
            }
            _ => None,
        }
    }

    /// Parse the main header of `codestream`, which starts at `start` in the
    /// input, going on from where an earlier parse of the same codestream
    /// stopped, and keep where this one stops, if the input ends inside the
    /// header. A main header read whole is kept ([`KeptMain`]), and a later
    /// call on the same codestream shares it instead of parsing it again.
    fn parse_main(
        &mut self,
        codestream: &[u8],
        start: usize,
    ) -> Result<Arc<codestream::ParsedHeader>> {
        if let Some(whole) = self
            .whole
            .as_deref()
            .filter(|whole| whole.holds_for(start, codestream))
        {
            return whole.parsed.clone();
        }
        self.whole = None;
        let from = self
            .main
            .take()
            .filter(|(at, main)| *at == start && main.len() <= codestream.len())
            .map(|(_, main)| main);
        let (main, parsed) = match codestream::parse_header_resumed(codestream, from) {
            Ok(parsed) => (parsed.main_header_len(), Ok(Arc::new(parsed))),
            Err((error, main, ended)) => {
                self.main = main.map(|main| (start, main));
                // A fault once the walk reached `SOT` is for good; a cut
                // header is kept as where its parse stopped, above.
                match ended.filter(|_| !matches!(error, Error::Incomplete(_))) {
                    Some(main) => (main, Err(error)),
                    None => return Err(error),
                }
            }
        };
        self.whole = Some(Box::new(KeptMain::of(
            codestream,
            start,
            main,
            parsed.clone(),
        )));
        parsed
    }
}

/// [`HeaderCache::largest`]: what [`settle`] gave for the count under the
/// largest cap, and what it was kept for. The bytes fed only grow (see
/// [`HeaderCache`]), so a codestream at the same start of the input and of
/// the same [`Extent`] holds the same bytes as far as the count reads, and
/// that count gives the same on any longer input for the same codestream,
/// main header, selected area and reduction. A codestream that grows, as a
/// raw one does until its `EOC`, is of another extent at each call, so it
/// does not reuse this, unless the count passed on the main header alone
/// and so read none of the bytes that grow. A header read keeps `strict`
/// off, and the sample limit is the decoder's, so neither is keyed. The
/// largest cap differs between calls only in the default limit it carries,
/// which no error under it names: every cap refusal there is
/// `AddressSpace`. A count that passes names none either.
struct KeptLargest {
    /// Where the codestream starts in the input.
    start: usize,
    /// Where the codestream's tile-parts close, or its length until they
    /// do. `None` for a count that passed on the main header alone
    /// ([`count_geometry`]), which holds for any bytes after the main
    /// header.
    extent: Option<Extent>,
    main: MainKey,
    area: codestream::markers::Rect,
    reduction: u8,
    stop: Option<Error>,
}

impl KeptLargest {
    /// Whether this was kept for what `key` is for. A `key` with no extent
    /// asks for a count kept for any.
    fn is_for(&self, key: &KeptLargest) -> bool {
        self.start == key.start
            && self.extent == key.extent
            && self.main == key.main
            && self.area == key.area
            && self.reduction == key.reduction
    }
}

/// How far a codestream's bytes reach, for the key of [`KeptLargest`].
///
/// A codestream whose tile-parts close at an `EOC` ends there: every
/// tile-part ends before it by its `Psot`, so the count of the tiles and
/// the walk for the decode's error for the tile-parts, which step from
/// tile-part to tile-part by their `Psot`, stop at the `EOC` and read
/// nothing after it, and in any longer input step through the same
/// tile-parts, each whole. Bytes after the `EOC` then change neither, so
/// such a codestream is keyed on where it ends. Any other is keyed on its
/// length, which a codestream that grows changes at each call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Extent {
    /// The tile-parts close at an `EOC` that ends this many bytes in.
    Closed(usize),
    /// They do not close in the bytes in, of this length.
    Open(usize),
}

/// [`HeaderCache::end`]: the walk of the tile-parts by their `Psot` that
/// finds where the codestream ends ([`jp2::EndWalk`]), from its first
/// `SOT`, at `sot`, kept for the codestream at `start` of the input and
/// `len` bytes long. A codestream at the same start in a longer input that
/// is no shorter extends it, as the input only grows, so the walk goes on
/// from there.
struct KeptEnd {
    start: usize,
    sot: usize,
    len: usize,
    walk: jp2::EndWalk,
}

/// [`HeaderCache::fault`], and what it was kept for.
struct KeptFault {
    /// Where the codestream starts in the input.
    start: usize,
    main: MainKey,
    /// It holds the bytes of the codestream it was kept for.
    walk: codestream::KeptWalk,
}

/// What a main header is keyed on: its length and a hash of its bytes, so
/// that each part keyed on it holds two integers for it, not a copy of the
/// parsed header. It is hashed once, when [`KeptMain`] keeps the header,
/// and a call that shares that header takes its key. It is sound because
/// the bytes fed only grow (see [`HeaderCache`]), so a main header read
/// whole stays the same. A change of options, which is of the reduction,
/// the layer cap or the region, drops only what was kept for the selection
/// and the reduction ([`HeaderCache::clear_selection`]): what it keeps
/// (the fault walk, the end of the codestream, the JP2 walks and the main
/// header, cut or whole) depends on none of those, and the header read
/// always reads with `strict` off. The hash is a cheap defense against a
/// read of another input on the same cache, and probabilistic.
#[derive(Clone, Copy, PartialEq, Eq)]
struct MainKey {
    len: usize,
    hash: u64,
}

impl MainKey {
    /// The key of the main header `parsed` read from the start of `bytes`.
    fn of(bytes: &[u8], parsed: &codestream::ParsedHeader) -> Self {
        Self::over(&bytes[..parsed.main_header_len().min(bytes.len())])
    }

    /// The key of the main header `main`, all of its bytes.
    fn over(main: &[u8]) -> Self {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        main.hash(&mut hasher);
        MainKey {
            len: main.len(),
            hash: hasher.finish(),
        }
    }
}

/// [`HeaderCache`]'s contents, and what they were kept for.
struct Kept {
    /// Where the codestream starts in the input.
    start: usize,
    /// The bytes of the codestream the last call read.
    len: usize,
    main: MainKey,
    /// The area the selection reads, on the reference grid.
    area: codestream::markers::Rect,
    /// Which tiles it reads.
    reads: Vec<bool>,
    reduction: u8,
    walk: Option<Walk>,
    /// The [`tier2::tile_counts`] under the main header of the tiles
    /// counted under it.
    counts: BTreeMap<u32, (u64, u64)>,
    /// [`Rescue::known`].
    known: BTreeMap<u32, Own>,
}

impl HeaderCache {
    /// What was kept, if it was kept for a codestream at `start` of the
    /// input that `len` bytes of it now extend, with the main header
    /// keyed `main`, the area read `area` and the reduction `reduction`.
    /// Anything else kept is dropped.
    fn take(
        &mut self,
        start: usize,
        len: usize,
        main: MainKey,
        area: codestream::markers::Rect,
        reduction: u8,
    ) -> Option<Box<Kept>> {
        self.kept.take().filter(|kept| {
            kept.start == start
                && kept.len <= len
                && kept.reduction == reduction
                && kept.area == area
                && kept.main == main
        })
    }

    /// Keep `kept` for the next call.
    fn keep(&mut self, kept: Box<Kept>) {
        self.kept = Some(kept);
    }

    /// The [`Extent`] of the codestream `bytes`, which starts at `start` of
    /// the input and has its first `SOT` at `sot`, the end of the main
    /// header the count read, going on with the walk of its tile-parts from
    /// where the last call left it ([`HeaderCache::end`]). The walk steps
    /// from that `SOT` by `Psot`, as the count's walks do.
    fn extent(&mut self, start: usize, bytes: &[u8], sot: usize) -> Extent {
        let fresh = || KeptEnd {
            start,
            sot,
            len: 0,
            walk: jp2::EndWalk::tile_parts_from(sot),
        };
        let end = self.end.get_or_insert_with(|| Box::new(fresh())).as_mut();
        if end.start != start || end.sot != sot || end.len > bytes.len() {
            *end = fresh();
        }
        end.len = bytes.len();
        match end.walk.closes_at(bytes) {
            Some(at) => Extent::Closed(at),
            None => Extent::Open(bytes.len()),
        }
    }

    /// Let go of what was kept for the selection and the reduction. The
    /// walk for the decode's error for the tile-parts depends on neither,
    /// and the header read always reads with `strict` off, so it is kept.
    pub(crate) fn clear_selection(&mut self) {
        self.kept = None;
        self.largest = None;
    }

    /// The fault walk kept, if it was kept for a codestream at `start` of
    /// the input with the main header keyed `main`. It checks itself that
    /// the input has not shrunk. Anything else kept is dropped.
    fn take_fault(&mut self, start: usize, main: MainKey) -> Option<codestream::KeptWalk> {
        self.fault
            .take()
            .filter(|kept| kept.start == start && kept.main == main)
            .map(|kept| kept.walk)
    }
}

/// The resolutions of tile-components `header` gives a tile.
fn resolutions(header: &codestream::MainHeader) -> u64 {
    header
        .components
        .iter()
        .map(|params| u64::from(params.coding.decomposition_levels) + 1)
        .sum()
}

/// The count of the tiles over a cap under the main header from their own
/// tile-part headers in `bytes`, for [`check_geometry`].
struct Rescue<'a> {
    bytes: &'a [u8],
    parsed: &'a codestream::ParsedHeader,
    /// Which tiles the selection reads.
    reads: &'a [bool],
    reduction: u8,
    cap: samples::Cap,
    strict: bool,
    /// The tiles that hold no sample, which need no tile-part.
    empty: codestream::markers::EmptyTiles<'a>,
    /// The walk of the tile-parts, from the first tile counted on, and
    /// where it found the first tile-part of each tile the selection reads:
    /// at index `tile - from`, for each tile from the first counted to the
    /// last read, 8 bytes a tile, or 0 where it has found none yet (a `SOT`
    /// is never at 0). `None` until a tile is counted, unless an earlier
    /// call on the start of the input kept one ([`HeaderCache`]).
    walk: Option<Walk>,
    /// Whether [`begin`](Self::begin) has been called.
    begun: bool,
    /// What [`count`](Self::count) read of the first tile-part of each tile
    /// it counted whose first tile-part is whole in the input, so that a
    /// later call on more of the input need not read it again. `None` where
    /// nothing is kept for a later call.
    known: Option<BTreeMap<u32, Own>>,
    /// The steps taken reading and counting the tiles' own headers.
    steps: u64,
    /// Whether [`own_fault`](Self::own_fault) has walked the tile-parts and
    /// found no fault, so that it walks them once at most.
    fault_free: bool,
    /// The walk for the decode's error for the tile-parts.
    faults: Faults,
}

/// What [`Rescue::count`] read of a tile's first tile-part, whole in the
/// input, which reads the same in any input that extends it.
#[derive(Clone, Copy)]
struct Own {
    /// [`may_set_coding`](codestream::FirstPart::may_set_coding).
    sets_coding: bool,
    /// What its header gave, or `None` if it was not read.
    header: Option<OwnHeader>,
}

/// [`Own::header`].
#[derive(Clone, Copy)]
enum OwnHeader {
    /// At fault ([`Rescue::own_fault`]).
    Fault,
    /// Read, and within the reduction (the one [`Kept`] is for): the
    /// resolutions it gives the tile, and its [`tier2::tile_counts`].
    Read {
        resolutions: u64,
        counts: (u64, u64),
    },
}

/// [`Rescue::walk`].
struct Walk {
    parts: codestream::FirstParts,
    from: usize,
    firsts: Vec<usize>,
}

impl<'a> Rescue<'a> {
    /// The walk, started for the tiles from `from` on if it has not started
    /// yet. A tile below where it started is never looked up.
    ///
    /// A walk an earlier call kept on the start of the input goes on, in the
    /// longer input, if it started at `from` or below: it has noted, or will
    /// note, every tile the selection reads from `from` on, where a walk
    /// from the start would. One that started above `from` is dropped.
    fn begin(&mut self, from: usize) -> &mut Walk {
        if !self.begun {
            self.begun = true;
            if self.walk.as_ref().is_some_and(|walk| walk.from > from) {
                self.walk = None;
            }
            if let Some(walk) = &mut self.walk {
                walk.parts.resume();
            }
        }
        let (parsed, reads) = (self.parsed, self.reads);
        self.walk.get_or_insert_with(|| {
            let span = reads
                .iter()
                .rposition(|&read| read)
                .map_or(0, |last| last + 1);
            Walk {
                parts: codestream::FirstParts::new(parsed),
                from,
                firsts: vec![0; span.saturating_sub(from)],
            }
        })
    }

    /// Tile `index`'s first tile-part, or `None` if the walk finds none, or
    /// none that reads as one, which the decode takes for a missing tile.
    fn find(&mut self, index: u32) -> Option<codestream::FirstPart<'a, 'a>> {
        let offset = self.first_part(index as usize)?;
        codestream::first_part_at(self.bytes, self.parsed, offset)
    }

    /// Where tile `index`'s first tile-part starts, or `None` if it has
    /// none. The walk goes on from where it stopped until it finds it,
    /// noting each tile the selection reads that it passes, so the
    /// tile-parts are walked once in all, and no further than the first
    /// tile-part of the last tile counted (to the end where a tile has
    /// none). The walk reads no tile-part header and takes no step of the
    /// budget: its cost is linear in the input.
    fn first_part(&mut self, index: usize) -> Option<usize> {
        let (bytes, reads) = (self.bytes, self.reads);
        let parsed = self.parsed;
        let walk = self.begin(index);
        let from = walk.from;
        let at = index.checked_sub(from)?;
        if *walk.firsts.get(at)? == 0 {
            let firsts = &mut walk.firsts;
            walk.parts.visit(bytes, parsed, |tile, part| {
                let tile = tile as usize;
                let wanted = tile
                    .checked_sub(from)
                    .filter(|_| reads.get(tile) == Some(&true));
                if let Some(first) = wanted.and_then(|seen| firsts.get_mut(seen)) {
                    if *first == 0 {
                        *first = part.offset();
                    }
                }
                if firsts.get(at) == Some(&0) {
                    ControlFlow::Continue(())
                } else {
                    ControlFlow::Break(())
                }
            });
        }
        walk.firsts.get(at).copied().filter(|&offset| offset != 0)
    }

    /// Count tile `index`, over a cap under the main header (`error`) or
    /// within them (`None`), as the decode counts it, and refuse it if the
    /// decode does: a tile with a tile-part under its own header (a
    /// tile-part `COD` or `COC` over the main header's), with the reduction
    /// checked first, as the decode checks it, and one with none with the
    /// decode's error for the tile-parts with `strict` on
    /// ([`walk_fault`](Self::walk_fault)) and not at all with it off (the
    /// decode leaves it out). A tile whose tile-part header is at fault
    /// gets the decode's error for the tile-parts
    /// ([`own_fault`](Self::own_fault)). A header that reads gives counts
    /// that hold: what `tile_counts` refuses, the parse refuses first. So a tile-part `COD`
    /// that brings a tile within the caps is admitted, and one that takes
    /// it over them is refused. A tile within them (`None`) whose first
    /// tile-part has no `COD` or `COC` is admitted unread and uncharged.
    ///
    /// The tiles are counted in index order, as the walk notes the
    /// tile-parts only from the first tile counted on. Only the header read
    /// here is held. `Ok(false)` means the steps passed [`GEOMETRY_STEPS`]
    /// and the rest is left to the decode.
    ///
    /// What [`known`](Self::known) holds of the tile stands in for reading
    /// its tile-part again, and is charged the same steps.
    fn count(&mut self, index: u32, over: Option<Over>) -> Result<bool> {
        let known = self.known.as_ref().and_then(|known| known.get(&index));
        if let Some(&Own {
            sets_coding,
            header,
        }) = known
        {
            if over.is_none() && !sets_coding {
                return Ok(true);
            }
            if let Some(header) = header {
                return self.count_known(index, header);
            }
        }
        // A tile with no tile-part: the decode refuses the file with `strict`
        // on, unless the tile holds no sample, and leaves the tile out with
        // it off.
        let part = match self.find(index) {
            Some(part) => part,
            None if self.strict && !self.empty.holds_no_sample(index) => {
                let cap = self.cap;
                return match self
                    .walk_fault()
                    .or_else(|| over.map(|over| over.error(index, cap)))
                {
                    Some(fault) => Err(fault),
                    None => Ok(true),
                };
            }
            None => return Ok(true),
        };
        let whole = part.is_whole();
        let sets_coding = part.may_set_coding();
        // A tile not over a cap under the main header whose tile-part
        // carries no `COD` or `COC` is coded as the main header has it, which
        // passed the reduction and the caps, so it is neither read nor
        // charged.
        if over.is_none() && !sets_coding {
            self.learn(index, whole, sets_coding, None);
            return Ok(true);
        }
        if !self.charge(self.read_cost()) {
            return Ok(false);
        }
        let Ok(own) = part.header() else {
            self.learn(index, whole, sets_coding, Some(OwnHeader::Fault));
            // With `strict` off a fault the input may yet complete is a cut,
            // where the decode's parse ends.
            if !self.strict && part.header_fault_may_be_cut() {
                return Ok(true);
            }
            return self.own_fault();
        };
        let resolutions = resolutions(&own);
        if !self.charge(resolutions) {
            return Ok(false);
        }
        check_reduction(&own, self.reduction, Some(index as usize))?;
        let counts = tier2::tile_counts(&own, index)?;
        self.learn(
            index,
            whole,
            sets_coding,
            Some(OwnHeader::Read {
                resolutions,
                counts,
            }),
        );
        self.check_own(index, counts)
    }

    /// [`count`](Self::count) for a tile whose own header gave `header`.
    fn count_known(&mut self, index: u32, header: OwnHeader) -> Result<bool> {
        if !self.charge(self.read_cost()) {
            return Ok(false);
        }
        let OwnHeader::Read {
            resolutions,
            counts,
        } = header
        else {
            return self.own_fault();
        };
        if !self.charge(resolutions) {
            return Ok(false);
        }
        // It was within the reduction when it was read, and is whole.
        self.check_own(index, counts)
    }

    /// Hold tile `index` to the caps under its own header, which gave its
    /// tile `counts`, as [`tier2::check_tile`] holds it.
    fn check_own(&self, index: u32, counts: (u64, u64)) -> Result<bool> {
        match tier2::check_counts(index, counts, self.cap) {
            Err(error @ Error::Limit(_)) => Err(error),
            _ => Ok(true),
        }
    }

    /// The error for a tile whose own tile-part header is at fault: the
    /// decode's error for the tile-parts, with
    /// `strict` as the read has it (`codestream::tile_parts_fault`), as
    /// the decode parses every tile-part before it counts any tile. A
    /// tile-part header at fault is one that parse finds, if it finds no
    /// fault before it, except, with `strict` off, a fault the input may
    /// yet complete, which [`count`](Self::count) leaves to the decode
    /// unwalked. Where the parse finds none, the tile is left to the
    /// decode. The tile-parts are walked once at most a call, and a call of
    /// [`IncrementalDecoder::header`](crate::IncrementalDecoder::header)
    /// goes on from the walk the last one kept ([`Faults`]).
    fn own_fault(&mut self) -> Result<bool> {
        if !self.fault_free {
            match self.faults.find(self.bytes, self.parsed, self.strict) {
                Some(fault) => return Err(fault),
                None => self.fault_free = true,
            }
        }
        Ok(true)
    }

    /// The steps reading a tile's header costs. It copies the main header's
    /// coding parameters when the tile-part overrides them, so it is charged
    /// a step for each component and, as that copy costs about ten counting
    /// steps per component, ten more, before it is read.
    fn read_cost(&self) -> u64 {
        11 * self.parsed.header.components.len() as u64
    }

    /// Charge `steps`, and whether they are within [`GEOMETRY_STEPS`].
    fn charge(&mut self, steps: u64) -> bool {
        self.steps = self.steps.saturating_add(steps);
        self.steps <= GEOMETRY_STEPS
    }

    /// Note in [`known`](Self::known) what tile `index`'s first tile-part
    /// gave, if it is `whole` in the input.
    fn learn(&mut self, index: u32, whole: bool, sets_coding: bool, header: Option<OwnHeader>) {
        if let Some(known) = self.known.as_mut().filter(|_| whole) {
            known.insert(
                index,
                Own {
                    sets_coding,
                    header,
                },
            );
        }
    }

    /// The error the decode gives for the tile-parts with `strict` on, for a
    /// tile the walk found no tile-part for. The decode parses the tile-parts
    /// before it counts a tile, so it refuses the file for the first fault
    /// its parse finds (in any tile's tile-part headers, or the chain), or
    /// for the missing tile, and never gets to the count. This is the error
    /// of that parse (`codestream::tile_parts_fault`), which reads the
    /// main header in place, the tile-part headers and not the tile data,
    /// and keeps no tile record. `None` only if the parse finds no fault,
    /// which the walk finding no tile-part rules out.
    fn walk_fault(&mut self) -> Option<Error> {
        self.faults.find(self.bytes, self.parsed, true)
    }
}

/// The largest reduction [`check_reduction`] lets the main header take: the
/// fewest decomposition levels of any component.
fn max_reduction(header: &codestream::MainHeader) -> u8 {
    header
        .components
        .iter()
        .map(|params| params.coding.decomposition_levels)
        .min()
        .unwrap_or(0)
}

/// A JP2 file read up to its tile data: the boxes, the codestream's main
/// header, the channel plans and the metadata. Everything here is checked
/// before any tile is read, so [`read_header`](crate::read_header) and
/// [`decode`](crate::decode) share it and report a header fault the same way.
pub(super) struct Jp2Prefix<'a> {
    pub(super) codestream: &'a [u8],
    /// Shared with what a header read keeps ([`KeptMain`]).
    pub(super) parsed: Arc<codestream::ParsedHeader>,
    pub(super) plans: jp2::ChannelPlans,
    pub(super) metadata: Jp2Metadata,
    /// The sRGB step, when the caller asked for it.
    pub(super) srgb: Option<jp2::SrgbPlan>,
    /// The area and components the decode returns.
    pub(super) selection: window::Selection,
    /// For a stream that may still grow, the first error of the read that a
    /// later box can replace ([`read_jp2_prefix`]), held back. It is `None`
    /// for a read of the whole input, which returns that error instead.
    pub(super) held: Option<Error>,
    /// The facts of the file that decide which errors of the tile-parts a
    /// read of a stream that may still grow holds back.
    pub(super) hold: Hold,
}

/// Read a JP2 file up to its tile data, in OpenJPEG's order, all of it
/// before any tile is read:
/// 1. the box walk, then the layout of the palette and channel definition
///    boxes, which OpenJPEG checks as it reads `jp2h`;
/// 2. the codestream's main header, then the sample limit, which OpenJPEG
///    does not have, on the area the selection reads;
/// 3. `ihdr` against SIZ, then the reduction, which OpenJPEG refuses as it
///    reads SIZ and then `COD` or `COC`;
/// 4. the selection, which OpenJPEG refuses when the decoded area is set;
/// 5. the channel plans against the components, then the header boxes after
///    the codestream, which OpenJPEG checks once it has decoded, then the
///    metadata;
/// 6. the sRGB step, which OpenJPEG does not refuse.
///
/// Steps 2 to 4 are in the codestream path's order. The one difference is
/// sRGB output: a codestream declares no color space, so the codestream path
/// refuses sRGB output of three or more components before the reduction and
/// the selection, while here the sRGB step is planned last, from the color
/// space and the channels the plans give.
///
/// With `streamed`, `bytes` are a stream that may still grow, and an error
/// that more bytes can replace is held:
///
/// - A fault in a box the input ends inside, before the codestream or after
///   it ([`jp2::BoxFault::open`]), as more bytes can complete the box or
///   change what it holds. Before the codestream there is no prefix to give,
///   so the fault comes back open; after it, it is held in
///   [`Jp2Prefix::held`].
/// - A refusal of the sRGB step, as [`Hold::gives`] has it for a stop with
///   no tile-part to come, as the step comes before them all. It comes after
///   the header boxes after the codestream, so it is held while a box yet
///   to come there can be at fault ([`jp2::AfterBoxes::Open`]). Past that,
///   once what those boxes give is the same whatever follows (a last
///   tile-part with `Psot = 0`, a walk after the codestream stopped by a
///   `jp2c` or an `XLBox` of 2^32 or more, or ending on a box of length 0
///   of a type it does not check, such as `xml `, or inside the header of
///   one whose type so far starts none it checks, or on a passing `colr` of
///   length 0), it is final where no byte changes it: the cap cannot grow,
///   or the step under the largest cap meets the same refusal. A size-limit
///   refusal more bytes lift is final only where no box after the
///   codestream can be read ([`jp2::AfterBoxes::Final`]), and held after a
///   passing `colr` of length 0.
///
/// The faults before these, and those of whole boxes, are final, as more
/// bytes change neither the boxes they are in nor the ones before them.
/// The metadata fails only on an internal inconsistency, so it is not held.
///
/// `cut` is what a header read keeps while the main header is cut short
/// ([`KeptCut`]): the main header's parse goes on from there. `walks` is what
/// it keeps of the walks past the boxes before the codestream ([`jp2::Walks`]),
/// which go on from there. The boxes they hold are lent to the parse and taken
/// back once it is read, whatever it gives. The metadata shares the lists of
/// reported boxes they keep ([`jp2::Lists`]) and adds those it reads to them.
/// With `open_last` off, it leaves out a last box of length 0 after the
/// codestream ([`jp2::metadata`]).
pub(super) fn read_jp2_prefix<'a>(
    bytes: &'a [u8],
    options: &DecodeOptions,
    streamed: bool,
    open_last: bool,
    cut: Option<&mut KeptCut>,
    walks: Option<&mut jp2::Walks>,
) -> std::result::Result<Jp2Prefix<'a>, jp2::BoxFault> {
    let work = &options.packet_work_limit;
    let open = |fault: jp2::BoxFault| jp2::BoxFault {
        open: streamed && fault.open,
        ..fault
    };
    match walks {
        Some(walks) => {
            // A read that ends in a final error before the metadata needs no
            // list of the boxes before the codestream, nor does a later read
            // that gives the same error, so the walks let go of them. A
            // refusal of the options or a limit keeps them, as other options
            // or more bytes can lift it, and the next read then needs them.
            let ends = |fault: &jp2::BoxFault| {
                !fault.open
                    && !matches!(
                        fault.error,
                        Error::Incomplete(_) | Error::InvalidOptions(_) | Error::Limit(_)
                    )
            };
            let file = match jp2::parse_boxes_kept(bytes, work, walks).map_err(open) {
                Ok(file) => file,
                Err(fault) => {
                    if ends(&fault) {
                        walks.release_lists();
                    }
                    return Err(fault);
                }
            };
            let reported = Some(walks.reported(&file));
            let mut listed = false;
            let prefix = read_jp2_file(
                bytes,
                options,
                streamed,
                cut,
                &file,
                reported,
                open_last,
                &mut listed,
            );
            walks.give_back(file);
            if prefix.as_ref().is_err_and(|fault| !listed && ends(fault)) {
                walks.release_lists();
            }
            prefix
        }
        None => {
            let file = jp2::parse_boxes(bytes, work).map_err(open)?;
            read_jp2_file(
                bytes, options, streamed, cut, &file, None, open_last, &mut false,
            )
        }
    }
}

/// [`read_jp2_prefix`] past the parse of the boxes, `file`. `listed` is set
/// once the read builds the metadata.
#[allow(clippy::too_many_arguments)]
fn read_jp2_file<'a>(
    bytes: &'a [u8],
    options: &DecodeOptions,
    streamed: bool,
    cut: Option<&mut KeptCut>,
    file: &jp2::Jp2File<'a>,
    reported: Option<jp2::KeptLists<'_>>,
    open_last: bool,
    listed: &mut bool,
) -> std::result::Result<Jp2Prefix<'a>, jp2::BoxFault> {
    // Whether the lists are kept for later reads.
    let keep = reported.is_some();
    // A one-shot read keeps what it reads for itself alone.
    let (mut fresh, mut fresh_before) = (jp2::Lists::default(), None);
    let mut fresh_icc = jp2::IccMemo::default();
    let mut fresh_fault = None;
    let jp2::KeptLists {
        lists: kept,
        before,
        icc,
        layout_fault,
    } = reported.unwrap_or(jp2::KeptLists {
        lists: &mut fresh,
        before: &mut fresh_before,
        icc: &mut fresh_icc,
        layout_fault: None,
    });
    let layout = jp2::box_layout(
        file,
        kept,
        before,
        layout_fault.unwrap_or(&mut fresh_fault),
        keep,
    )?;
    let parsed = match cut {
        Some(cut) => {
            // The boxes before the codestream are read and pass, and more
            // bytes do not change them.
            let start = file
                .codestream
                .as_ptr()
                .addr()
                .wrapping_sub(bytes.as_ptr().addr());
            cut.jp2c = Some(start);
            let parsed = cut.parse_main(file.codestream, start);
            // The main header is cut short and no byte appended changes the
            // codestream, so every read of more bytes gives this error:
            // the boxes before it are whole and pass, and nothing it parses
            // changes. Where the walk after the codestream is settled
            // (`AfterBoxes::Final`), a cut main header means the codestream is
            // a whole `jp2c` box's payload, by the arms of
            // `locate_codestream`:
            // - an end found at `EOC`, whatever the walk after it met (a
            //   `jp2c`, an `XLBox` of 2^32 or more, or a box of length 0 of
            //   a type it does not check), a tile-part of `Psot = 0` run to
            //   the end of the input, or one cut two bytes past the box: the
            //   walk stepped through the main header to an `SOT` in the
            //   codestream, so the header is whole, not cut;
            // - a payload that ends in `FF D9` before a tile-part of
            //   `Psot = 0`, or a broken walk: the codestream is the payload.
            //   Where the box is whole, it is fixed. Where the input cuts the
            //   box, the payload is the rest of the input, the walk's own
            //   bytes, which reach an `SOT` or a fault, so the parse does not
            //   stop cut short.
            //
            // Where the walk that finds where the codestream ends is cut
            // short, and the box is whole, the codestream is the box's
            // payload until more bytes let that walk reach an end or a
            // fault, so a later read gives this error while it does not
            // ([`KeptCut::main_still_cut`]).
            if let Err(error @ Error::Incomplete(_)) = &parsed {
                if file.after == jp2::AfterBoxes::Final {
                    cut.main = None;
                    cut.ended = Some(error.clone());
                } else if let Some(walk) = file.end_walk {
                    cut.unended = Some((walk, error.clone()));
                }
            }
            parsed?
        }
        None => Arc::new(codestream::parse_header(file.codestream)?),
    };
    let siz = &parsed.header.siz;
    let cap = samples::cap(&options.sample_limit, bytes.len());
    let selection = window::select(siz, options);
    if let Ok(selection) = &selection {
        samples::check_read(siz, selection, options.resolution_reduction, cap)?;
    }
    jp2::check_against_siz(&file.header, siz)?;
    check_reduction(&parsed.header, options.resolution_reduction, None)?;
    let selection = selection?;
    // A component subset names codestream components, which come out as
    // coded: OpenJPEG bypasses the JP2 channel transforms under `-c`.
    let raw_channels = options.raw_channels || options.components.is_some();
    // A palette expands the area the decode returns.
    let plans = jp2::ChannelPlans::plan(
        &layout,
        &selection.area,
        options.resolution_reduction,
        cap,
        raw_channels,
    )?;
    let mut held = match jp2::check_after_codestream(file, raw_channels) {
        Err(fault) if streamed && fault.open => Some(fault.error),
        checked => {
            checked.map_err(|fault| fault.error)?;
            None
        }
    };
    // From here on the read has built the metadata's lists, so a later
    // fault does not let them go ([`jp2::Walks::release_lists`]).
    *listed = true;
    let mut metadata = jp2::metadata(file, &plans, siz, kept, before, open_last)?;
    if selection.subset {
        metadata.channels = pick(metadata.channels, &selection.order);
    }
    let hold = Hold::of(file);
    let srgb = match options.color {
        ColorOutput::AsCoded => None,
        ColorOutput::Srgb => {
            match plan_srgb_step(&metadata, &plans, &selection, siz, options, cap, icc) {
                Ok(plan) => {
                    // A converted image is sRGB (or gray) and carries no
                    // profile, as OpenJPEG reports it.
                    plan.describe(&mut metadata);
                    Some(plan)
                }
                Err(error) if streamed => {
                    // The decode plans the step before it parses any tile-part,
                    // so none can bring a fault first: the refusal is held as a
                    // stop past tile-parts that closed is. Only the first error
                    // is held: it is the one the decode gives.
                    let stop = Stop {
                        error,
                        fault: false,
                        closed: true,
                    };
                    // A guard that changes no answer today: the step's only
                    // check on the cap, its output against the sample limit,
                    // comes after every check that refuses it as `Unsupported`,
                    // and a size-limit refusal more bytes lift does not reach
                    // here (`Hold::gives`). So the step under the largest cap
                    // meets the same refusal. A check on the cap placed before
                    // one of those would need it: under a larger cap that check
                    // passes and another refusal comes, so the first must hold.
                    // It is kept for that, as `Hold::gives` says of its guards.
                    let largest = || {
                        let largest = samples::Cap {
                            allowed: samples::ADDRESSABLE_SAMPLES,
                            ..cap
                        };
                        plan_srgb_step(&metadata, &plans, &selection, siz, options, largest, icc)
                            .err()
                    };
                    if held.is_some() || !hold.gives(&stop, cap, largest) {
                        held.get_or_insert(stop.error);
                        None
                    } else {
                        return Err(stop.error.into());
                    }
                }
                Err(error) => return Err(error.into()),
            }
        }
    };
    Ok(Jp2Prefix {
        codestream: file.codestream,
        parsed,
        plans,
        metadata,
        srgb,
        selection,
        held,
        hold,
    })
}

/// Plan the sRGB step of a JP2 file under the sample limit `cap`
/// ([`read_jp2_prefix`]'s step 6).
fn plan_srgb_step(
    metadata: &Jp2Metadata,
    plans: &jp2::ChannelPlans,
    selection: &window::Selection,
    siz: &codestream::markers::Siz,
    options: &DecodeOptions,
    cap: samples::Cap,
    icc: &mut jp2::IccMemo,
) -> Result<jp2::SrgbPlan> {
    let plan = jp2::plan_srgb(
        metadata,
        plans,
        &selection.area,
        options.resolution_reduction,
        cap,
        icc,
    )?;
    // Chroma replication keys on the parity of the area's origin on the
    // reference grid (the full-resolution one, whatever the reduction), so
    // on part of the image it would not give the crop of the whole image's
    // conversion. An area equal to the image (a window clipped to it, or the
    // only tile) is the whole image.
    if plan.replicates_chroma() && selection.area.image_rect() != siz.image_rect() {
        return Err(Error::unsupported(
            "sRGB output from sub-sampled sYCC chroma on an area smaller than the image, under \
             `DecodeOptions::region`",
        ));
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Region, SampleLimit, Window};

    /// `tiles` tiles of 520 x 512 in a row, each in `parts` tile-parts: over
    /// the precinct cap under the main header (1x1 precincts, 266,240 a
    /// tile), and brought within by a tile-part `COD` of the maximal
    /// precincts in its first tile-part. Each tile's parts come together,
    /// in tile order, so a walk to a tile's first tile-part passes every
    /// tile-part before it. The tiles of `refused` have no tile-part `COD`,
    /// so they are over the cap, and the tiles of `missing` no tile-part.
    fn rescued_tiles(tiles: u32, parts: u8, refused: &[u32], missing: &[u32]) -> Vec<u8> {
        rescued_tiles_of_width(520, tiles, parts, refused, missing)
    }

    /// The same with tiles `width` x 512: 512 gives 2^18 precincts a tile,
    /// which is within the cap, where 520 is over it.
    fn rescued_tiles_of_width(
        width: u32,
        tiles: u32,
        parts: u8,
        refused: &[u32],
        missing: &[u32],
    ) -> Vec<u8> {
        use crate::synth;
        let mut cod = synth::cod_body(1, 0, 4, 0);
        cod[0] = 1;
        cod.push(0x00);
        let siz = synth::siz_body([width * tiles, 512, 0, 0, width, 512, 0, 0], &[[7, 1, 1]]);
        let mut bytes = [
            vec![0xFF, 0x4F],
            synth::seg(0xFF51, &siz),
            synth::seg(0xFF52, &cod),
            synth::seg(0xFF5C, &synth::qcd_none_body(2, &[8])),
        ]
        .concat();
        let own = synth::seg(0xFF52, &synth::cod_body(1, 0, 4, 0));
        for tile in (0..tiles).filter(|tile| !missing.contains(tile)) {
            for part in 0..parts {
                let extra: &[u8] = if part == 0 && !refused.contains(&tile) {
                    &own
                } else {
                    &[]
                };
                let data: &[u8] = if part == 0 { &[0] } else { &[] };
                bytes.extend(synth::tile_part(tile as u16, part, parts, extra, data));
            }
        }
        bytes.extend_from_slice(&[0xFF, 0xD9]);
        bytes
    }

    /// Four tiles of 2080 x 1024 from an image origin of 2079, one
    /// component sub-sampled 2 across, so tile 0 spans grid columns 2079 to
    /// 2080, component columns ceil(2079/2) = 1040 to 1040: it holds no
    /// sample, and has no tile-part. Under the main header (one level, 1x1
    /// precincts at resolution 0) tiles 1 to 3 are over the precinct cap;
    /// each one's own `COD` (maximal precincts) brings it within. The
    /// header read looks for a missing tile below the first tile over the
    /// cap, and must pass over tile 0 as the decode does, which then counts
    /// tile 1 under its own `COD` and accepts the file. Without that, the
    /// read refused tile 1 as over the cap (532480 precincts), where the
    /// decode gives the image.
    #[test]
    fn a_tile_with_no_sample_and_no_tile_part_is_not_missing_below_a_rescued_tile() {
        use crate::synth;
        let mut cod = synth::cod_body(1, 1, 4, 0);
        cod[0] = 1;
        cod.extend([0x00, 0x11]);
        let siz = synth::siz_body([2080 * 4, 1024, 2079, 0, 2080, 1024, 0, 0], &[[7, 2, 1]]);
        let mut bytes = [
            vec![0xFF, 0x4F],
            synth::seg(0xFF51, &siz),
            synth::seg(0xFF52, &cod),
            synth::seg(0xFF5C, &synth::qcd_none_body(2, &[8, 9, 9, 10])),
        ]
        .concat();
        let own = synth::seg(0xFF52, &synth::cod_body(1, 1, 4, 0));
        for tile in 1..4u16 {
            bytes.extend(synth::tile_part(tile, 0, 1, &own, &[0, 0]));
        }
        bytes.extend_from_slice(&[0xFF, 0xD9]);
        for strict in [true, false] {
            for reduction in [0, 1] {
                let options = DecodeOptions::default()
                    .with_strict(strict)
                    .with_resolution_reduction(reduction);
                let decoded = crate::decode_with(&bytes, &options).map(|_| ());
                assert!(decoded.is_ok(), "strict {strict}, reduction {reduction}");
                let header = crate::read_header_with(&bytes, &options).map(|_| ());
                assert_eq!(
                    format!("{header:?}"),
                    format!("{decoded:?}"),
                    "strict {strict}, reduction {reduction}"
                );
            }
        }
    }

    /// The `SOT` marker segments `read_header_with` reads on `bytes` under
    /// `options`, after checking that it admits them.
    fn sot_reads(bytes: &[u8], options: &DecodeOptions) -> u64 {
        let (reads, header) = sot_reads_of(bytes, options);
        header.expect("the header is admitted");
        reads
    }

    /// The same, and what the header read gives.
    fn sot_reads_of(bytes: &[u8], options: &DecodeOptions) -> (u64, Result<Header>) {
        codestream::tests::SOT_READS.with(|reads| reads.set(0));
        let header = read_header(bytes, options);
        (
            codestream::tests::SOT_READS.with(std::cell::Cell::get),
            header,
        )
    }

    /// The header read walks the tile-parts once to find the first
    /// tile-part of each tile over a cap under the main header, and then
    /// reads each of those by its offset: 64 tiles of 16 tile-parts, all
    /// over the cap and each brought within by its own `COD`, cost the `SOT`s
    /// of one walk, up to the last tile's first tile-part (1009 of 1024),
    /// and one `SOT` a tile. A walk for each batch of 1, 2, 4 and so on
    /// tiles would be seven walks, and one a tile 64.
    #[test]
    fn the_rescue_walks_the_tile_parts_once() {
        let bytes = rescued_tiles(64, 16, &[], &[]);
        for strict in [true, false] {
            let options = DecodeOptions::default().with_strict(strict);
            let reads = sot_reads(&bytes, &options);
            assert_eq!(reads, 63 * 16 + 1 + 64);
            // Within the bar of 1.5 walks.
            assert!(reads * 2 <= 3 * 64 * 16, "{reads}");
        }
        // Not where nothing is over a cap: a tile the size admits is not
        // counted, so nothing past the first `SOT` is read. Tiles of 512 x
        // 512 hold 2^18 precincts, the cap's floor on every target, so none
        // is over it under the default.
        let within = rescued_tiles_of_width(512, 64, 16, &[], &[]);
        assert_eq!(sot_reads(&within, &DecodeOptions::default()), 0);
        // The same where a larger limit lifts the cap past 520 x 512. On a
        // 32-bit target `Raised(4)` cannot lift the precinct cap past the
        // address space (see `ADDRESSABLE_SAMPLES`), so the 520-wide tiles
        // are still over it and the rescue walk runs as under the default.
        let raised = DecodeOptions::default().with_sample_limit(SampleLimit::Raised(4));
        #[cfg(target_pointer_width = "64")]
        let expected = 0;
        #[cfg(not(target_pointer_width = "64"))]
        let expected = 63 * 16 + 1 + 64;
        assert_eq!(sot_reads(&bytes, &raised), expected);
    }

    /// The walk stops at the first tile-part of the last tile over a cap
    /// that the selection reads: a window of tiles 2 and 3 of 64 walks the
    /// 48 tile-parts of tiles 0 to 2 and stops at tile 3's first, and reads
    /// the two tiles' by offset.
    #[test]
    fn the_rescue_walk_stops_at_the_last_tile_read() {
        let bytes = rescued_tiles(64, 16, &[], &[]);
        let window = Window::new(2 * 520, 0, 4 * 520, 512);
        let options = DecodeOptions::default().with_region(Region::Window(window));
        assert_eq!(sot_reads(&bytes, &options), 3 * 16 + 1 + 2);
        // A tile read alone: the walk passes the tile-parts before it.
        let options = DecodeOptions::default().with_region(Region::Tile(63));
        assert_eq!(sot_reads(&bytes, &options), 63 * 16 + 1 + 1);
    }

    /// The walk goes only as far as the tile it counts: where tile 1 of 64
    /// is refused, it walks the 16 tile-parts of tile 0 and tile 1's first,
    /// and reads tiles 0 and 1 by offset. The refusal then looks for the
    /// error of the decode's parse of the tile-parts, which the decode runs
    /// before it counts any tile ([`codestream::tile_parts_fault`]). That
    /// walk reads the `SOT` of every tile-part, and with `strict` on, once,
    /// when tile 0 has all 16 of its tile-parts, looks ahead for a 17th (the
    /// `TPsot == TNsot` correction), which reads each `SOT` after it up to
    /// the `EOC`. With `strict` off the look-ahead only changes the counts
    /// in an error, so it is not taken here. A tile with no tile-part takes
    /// the first walk to the end of the tile-parts.
    #[test]
    fn a_refusal_at_an_early_tile_walks_little() {
        // The `SOT`s the fault walk reads over `parts` tile-parts of 16 a
        // tile.
        let fault_walk = |parts: u64, strict: bool| parts + if strict { parts - 16 + 1 } else { 0 };
        let bytes = rescued_tiles(64, 16, &[1], &[]);
        for strict in [false, true] {
            let options = DecodeOptions::default().with_strict(strict);
            let (reads, header) = sot_reads_of(&bytes, &options);
            assert!(matches!(header, Err(Error::Limit(_))), "{header:?}");
            assert_eq!(reads, 16 + 1 + 2 + fault_walk(64 * 16, strict));
        }
        // Tile 1's tile-parts left out: with `strict` on the walk runs to
        // `EOC` to find it has none, and the file is refused with the
        // decode's error for the tile-parts.
        let missing = rescued_tiles(64, 16, &[], &[1]);
        let (reads, header) = sot_reads_of(&missing, &DecodeOptions::default());
        let decoded = crate::decode_with(&missing, &DecodeOptions::default());
        assert!(matches!(header, Err(Error::Codestream(_))), "{header:?}");
        assert_eq!(
            format!("{:?}", header.err()),
            format!("{:?}", decoded.err())
        );
        assert_eq!(reads, 63 * 16 + 1 + 1 + fault_walk(63 * 16, true));
        // With it off the tile is left out and the rest are read by offset.
        assert_eq!(
            sot_reads(&missing, &DecodeOptions::default().with_strict(false)),
            63 * 16 + 1 + 63
        );
    }

    /// `IncrementalDecoder::header` goes on from what its last call found,
    /// so calling it after each feed reads each `SOT` about once in all: 64
    /// tiles of 16 tile-parts, each over the cap under the main header and
    /// brought within by its own `COD`, fed 5 bytes at a time. A call reads
    /// the `SOT`s fed since the last one, the one where the walk stopped for
    /// want of bytes, and that of a first tile-part not yet whole. A read
    /// from the start on each call reads them all again.
    #[test]
    fn header_after_each_feed_reads_each_sot_about_once() {
        let bytes = rescued_tiles(64, 16, &[], &[]);
        let lenient = DecodeOptions::default().with_strict(false);
        let mut decoder =
            crate::IncrementalDecoder::new(DecodeOptions::default()).expect("valid options");
        let (mut kept, mut afresh, mut calls) = (0, 0, 0u64);
        for chunk in bytes.chunks(5) {
            decoder.feed(chunk);
            codestream::tests::SOT_READS.with(|reads| reads.set(0));
            let header = decoder.header();
            kept += codestream::tests::SOT_READS.with(std::cell::Cell::get);
            let (reads, alone) = sot_reads_of(decoder.bytes(), &lenient);
            afresh += reads;
            calls += 1;
            let alone = match alone {
                Ok(header) => Ok(Some(header)),
                Err(Error::Incomplete(_)) => Ok(None),
                Err(error) => Err(error),
            };
            assert_eq!(format!("{header:?}"), format!("{alone:?}"));
        }
        let parts = 64 * 16;
        eprintln!("{kept} reads in {calls} calls, {afresh} from the start");
        assert!(kept > 0);
        assert!(kept <= parts + 2 * calls, "{kept} reads in {calls} calls");
        assert!(kept * 100 < afresh, "{kept} reads, {afresh} from the start");
    }

    /// The same where each call refuses tile 1, or holds the refusal back
    /// until the `EOC`, and so walks the tile-parts
    /// fed for the decode's error for them first: the walk goes on from
    /// where the last call kept it, so the calls read each `SOT` about once
    /// in all. A walk from the start on each call read 3,083,441 here.
    #[test]
    fn header_after_each_feed_of_a_refused_tile_walks_about_once() {
        let bytes = rescued_tiles(64, 16, &[1], &[]);
        let lenient = DecodeOptions::default().with_strict(false);
        let mut decoder =
            crate::IncrementalDecoder::new(DecodeOptions::default()).expect("valid options");
        let (mut kept, mut calls, mut refusals) = (0, 0u64, 0);
        for chunk in bytes.chunks(5) {
            decoder.feed(chunk);
            codestream::tests::SOT_READS.with(|reads| reads.set(0));
            let header = decoder.header();
            kept += codestream::tests::SOT_READS.with(std::cell::Cell::get);
            calls += 1;
            let alone = match read_header(decoder.bytes(), &lenient) {
                Ok(header) => Ok(Some(header)),
                Err(Error::Incomplete(_)) => Ok(None),
                Err(error) => Err(error),
            };
            let held = held_while_open(&header, &alone, decoder.bytes().len() < bytes.len());
            refusals += u64::from(held || matches!(header, Err(Error::Limit(_))));
            if !held {
                assert_eq!(format!("{header:?}"), format!("{alone:?}"));
            }
        }
        let parts = 64 * 16;
        eprintln!("{kept} reads in {calls} calls, {refusals} refusals");
        assert!(refusals * 10 > calls * 9, "{refusals} of {calls}");
        assert!(kept <= parts + 2 * calls, "{kept} reads in {calls} calls");
    }

    /// The same where tile 0 is refused and tile 1's own header is at
    /// fault: a `COD` of one level under a main `QCD` of one step, which
    /// the decode's parse refuses for the tile-parts. The fault walk stops
    /// in tile 1's first tile-part and is kept there, so the calls still
    /// read each `SOT` about once in all. The read meets that fault through
    /// tile 0's refusal, which a larger cap lifts, so on a 64-bit target
    /// `header` holds it, the file whole too, while the one-shot read gives
    /// it.
    #[test]
    fn header_after_each_feed_of_a_tile_header_at_fault_walks_about_once() {
        use crate::synth;
        let mut cod = synth::cod_body(1, 0, 4, 0);
        cod[0] = 1;
        cod.push(0x00);
        let siz = synth::siz_body([520 * 64, 512, 0, 0, 520, 512, 0, 0], &[[7, 1, 1]]);
        let mut bytes = [
            vec![0xFF, 0x4F],
            synth::seg(0xFF51, &siz),
            synth::seg(0xFF52, &cod),
            synth::seg(0xFF5C, &synth::qcd_none_body(2, &[8])),
        ]
        .concat();
        let own = synth::seg(0xFF52, &synth::cod_body(1, 0, 4, 0));
        let at_fault = synth::seg(0xFF52, &synth::cod_body(1, 1, 4, 0));
        for tile in 0..64u16 {
            let header: &[u8] = match tile {
                0 => &[],
                1 => &at_fault,
                _ => &own,
            };
            bytes.extend(synth::tile_part(tile, 0, 16, header, &[0]));
            for part in 1..16 {
                bytes.extend(synth::tile_part(tile, part, 16, &[], &[]));
            }
        }
        bytes.extend([0xFF, 0xD9]);
        let lenient = DecodeOptions::default().with_strict(false);
        assert!(
            matches!(read_header(&bytes, &lenient), Err(Error::Marker(_))),
            "{:?}",
            read_header(&bytes, &lenient)
        );
        let mut decoder =
            crate::IncrementalDecoder::new(DecodeOptions::default()).expect("valid options");
        let (mut kept, mut calls, mut faults) = (0, 0u64, 0);
        for chunk in bytes.chunks(5) {
            decoder.feed(chunk);
            codestream::tests::SOT_READS.with(|reads| reads.set(0));
            let header = decoder.header();
            kept += codestream::tests::SOT_READS.with(std::cell::Cell::get);
            calls += 1;
            let alone = match read_header(decoder.bytes(), &lenient) {
                Ok(header) => Ok(Some(header)),
                Err(Error::Incomplete(_)) => Ok(None),
                Err(error) => Err(error),
            };
            // The read meets the fault only through tile 0's refusal, which
            // a larger cap takes away. Where the cap grows with the input,
            // as on a 64-bit target, `header` holds it, even at the `EOC`;
            // on a 32-bit one the cap is at the address space, and it gives
            // it.
            let fault_held = matches!((&header, &alone), (Ok(Some(_)), Err(Error::Marker(_))));
            assert!(!fault_held || cfg!(target_pointer_width = "64"));
            // Both sides: a held fault is one the read under the largest
            // limit does not meet, and an error given is one it does.
            let unlimited = lenient
                .clone()
                .with_sample_limit(crate::SampleLimit::Unlimited);
            let largest = read_header(decoder.bytes(), &unlimited);
            if fault_held {
                assert!(largest.is_ok(), "{largest:?}");
            }
            if let Err(error) = &header {
                assert_eq!(format!("{:?}", largest.err()), format!("{:?}", Some(error)));
            }
            faults += u64::from(fault_held || matches!(header, Err(Error::Marker(_))));
            if !fault_held && !held_while_open(&header, &alone, decoder.bytes().len() < bytes.len())
            {
                assert_eq!(format!("{header:?}"), format!("{alone:?}"));
            }
        }
        #[cfg(target_pointer_width = "64")]
        assert!(matches!(decoder.header(), Ok(Some(_))));
        let parts = 64 * 16;
        eprintln!("{kept} reads in {calls} calls, {faults} at fault");
        assert!(faults * 10 > calls * 9, "{faults} of {calls}");
        assert!(kept <= parts + 2 * calls, "{kept} reads in {calls} calls");
    }

    /// Whether `header`, an incremental decoder's, holds back the tile
    /// refusal `alone`, the header read's, on bytes that have not reached the
    /// `EOC` (`open`). A later tile-part may hold a fault that comes first,
    /// so the header holds the refusal until the `EOC` is in, whether more
    /// bytes lift it (the default cap on a 64-bit target) or not (the
    /// address space on a 32-bit one).
    fn held_while_open(
        header: &Result<Option<Header>>,
        alone: &Result<Option<Header>>,
        open: bool,
    ) -> bool {
        let held = matches!((header, alone), (Ok(Some(_)), Err(Error::Limit(_))));
        assert!(!held || open, "held at the EOC: {alone:?}");
        held
    }

    /// A gray codestream of `tiles` tiles in a row, whose main header and
    /// tiles' first tile-parts are `main` and `own(tile)`, as marker
    /// segments, with an empty packet in each tile.
    fn tiles_of(grid: [u32; 8], main: &[Vec<u8>], own: impl Fn(u16) -> Vec<u8>) -> Vec<u8> {
        use crate::synth;
        let siz = synth::siz_body(grid, &[[7, 1, 1]]);
        let mut bytes = [vec![0xFF, 0x4F], synth::seg(0xFF51, &siz), main.concat()].concat();
        let tiles = (grid[0] - grid[6]).div_ceil(grid[4]) * (grid[1] - grid[7]).div_ceil(grid[5]);
        for tile in 0..tiles as u16 {
            bytes.extend(synth::tile_part(tile, 0, 1, &own(tile), &[0]));
        }
        bytes.extend_from_slice(&[0xFF, 0xD9]);
        bytes
    }

    /// A main header read whole is kept, and a later read of a codestream at
    /// the same start that extends the one parsed shares it, with the key
    /// hashed once. A codestream at another start, a shorter one, or one
    /// whose main header's bytes differ is parsed again, and its header
    /// kept instead.
    #[test]
    fn a_whole_main_header_is_kept_for_one_codestream() {
        let main = [
            crate::synth::seg(0xFF52, &crate::synth::cod_body(1, 1, 4, 0)),
            crate::synth::seg(0xFF5C, &crate::synth::qcd_none_body(2, &[8; 4])),
        ];
        let whole = tiles_of([64, 64, 0, 0, 64, 64, 0, 0], &main, |_| Vec::new());
        let mut cut = KeptCut::default();
        let first = cut.parse_main(&whole, 0).expect("a main header");
        let kept = |cut: &KeptCut, start: usize| main_key(Some(cut), start, &whole, &first);
        assert!(kept(&cut, 0) == MainKey::of(&whole, &first));
        let longer = [&whole[..], &[0; 64]].concat();
        let again = cut.parse_main(&longer, 0).expect("a main header");
        assert!(Arc::ptr_eq(&first, &again), "not shared");
        // The key is the one kept: a codestream whose main header hashes
        // otherwise is never asked for it with this parse.
        let other = vec![0; whole.len()];
        let key = main_key(Some(&cut), 0, &other, &first);
        assert!(key == MainKey::of(&whole, &first) && key != MainKey::of(&other, &first));

        // Another start.
        let moved = cut.parse_main(&whole, 8).expect("a main header");
        assert!(!Arc::ptr_eq(&first, &moved));
        // Shorter than the codestream parsed.
        let short = cut
            .parse_main(&whole[..whole.len() - 1], 8)
            .expect("a main header");
        assert!(!Arc::ptr_eq(&moved, &short));
        // Another main header of the same length: one guard bit, not two.
        let mut changed = whole.clone();
        let qcd = changed
            .windows(2)
            .position(|code| code == [0xFF, 0x5C])
            .expect("the QCD");
        changed[qcd + 4] = 1 << 5;
        let first = cut.parse_main(&whole, 0).expect("a main header");
        let other = cut.parse_main(&changed, 0).expect("a main header");
        assert!(!Arc::ptr_eq(&first, &other));
        assert_ne!(first.header, other.header);

        // A main header refused once whole is kept as its error, keyed on
        // its own bytes: here one without its `QCD`, of the same length as
        // `whole`, padded with a `COM`.
        let qcd_len = main[1].len();
        let com = crate::synth::seg(0xFF64, &vec![0; qcd_len - 4]);
        let refused = tiles_of(
            [64, 64, 0, 0, 64, 64, 0, 0],
            &[main[0].clone(), com],
            |_| Vec::new(),
        );
        assert_eq!(refused.len(), whole.len());
        let error = cut.parse_main(&refused, 0).expect_err("no `QCD`");
        assert!(cut.whole.is_some(), "the refusal is kept");
        let again = cut.parse_main(&refused, 0).expect_err("no `QCD`");
        assert_eq!(format!("{again:?}"), format!("{error:?}"));
        // Another codestream at the same start is parsed again.
        cut.parse_main(&whole, 0).expect("a main header");
    }

    /// The debug check sees a change in the first or last 4 KiB of a long
    /// kept input, and not one between them.
    #[cfg(debug_assertions)]
    #[test]
    #[cfg_attr(
        target_os = "wasi",
        ignore = "a panic aborts on wasm32-wasip1, so `catch_unwind` cannot catch it"
    )]
    fn a_kept_cut_sees_a_change_at_either_end_of_a_long_input() {
        let jp2 = |fill: u8, flip: Option<usize>| {
            let mut bytes = vec![0, 0, 0, 12, b'j', b'P', b' ', b' ', 0x0D, 0x0A, 0x87, 0x0A];
            bytes.extend_from_slice(&[0, 0, 0, 20, b'f', b't', b'y', b'p', b'j', b'p', b'2', b' ']);
            bytes.extend_from_slice(&[0, 0, 0, 0, b'j', b'p', b'2', b' ']);
            bytes.extend_from_slice(&[0, 0x10, 0, 0, b'x', b'm', b'l', b' ']);
            bytes.resize(1 << 16, fill);
            if let Some(at) = flip {
                bytes[at] ^= 1;
            }
            bytes
        };
        let options = DecodeOptions::default().with_strict(false);
        let kept_for = |bytes: &[u8]| {
            let mut kept = HeaderCache::default();
            let first = read_header_kept(bytes, &options, Some(&mut kept));
            assert!(matches!(first, Err(Error::Incomplete(_))), "{first:?}");
            assert!(kept.cut.is_some(), "the cut was not kept");
            kept
        };
        let base = jp2(7, None);
        let len = base.len();
        // Unchanged bytes, and a change in the middle that the sample does
        // not see, do not panic.
        let mut kept = kept_for(&base);
        let _ = read_header_kept(&jp2(7, Some(len / 2)), &options, Some(&mut kept));
        let mut kept = kept_for(&base);
        let _ = read_header_kept(&base, &options, Some(&mut kept));
        for at in [40, 4000, len - 4000, len - 1] {
            let result = std::panic::catch_unwind(|| {
                let mut kept = kept_for(&base);
                let _ = read_header_kept(&jp2(7, Some(at)), &options, Some(&mut kept));
            });
            let payload = result.expect_err(&format!("a change at {at} went unseen"));
            let message = payload
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| payload.downcast_ref::<&str>().copied())
                .unwrap_or_default();
            assert!(message.contains("must only grow"), "at {at}: {message}");
        }
    }

    /// The debug check hashes a bounded sample, so a call costs the same
    /// however much of a large box before the codestream is in: fed in
    /// chunks, the bytes hashed grow with the calls, not with the input.
    #[cfg(debug_assertions)]
    #[test]
    fn the_debug_check_of_a_kept_cut_hashes_a_bounded_sample() {
        let mut bytes = vec![0, 0, 0, 12, b'j', b'P', b' ', b' ', 0x0D, 0x0A, 0x87, 0x0A];
        bytes.extend_from_slice(&[0, 0, 0, 20, b'f', b't', b'y', b'p', b'j', b'p', b'2', b' ']);
        bytes.extend_from_slice(&[0, 0, 0, 0, b'j', b'p', b'2', b' ']);
        bytes.extend_from_slice(&[0, 0x80, 0, 0, b'x', b'm', b'l', b' ']);
        bytes.resize(8 << 20, 0);
        let options = DecodeOptions::default().with_strict(false);
        let mut kept = HeaderCache::default();
        HASHED.with(|hashed| hashed.set(0));
        let chunk = 64 << 10;
        let calls = bytes.len() / chunk;
        for call in 1..=calls {
            let read = read_header_kept(&bytes[..call * chunk], &options, Some(&mut kept));
            assert!(matches!(read, Err(Error::Incomplete(_))), "{read:?}");
            assert!(kept.cut.is_some(), "the cut was not kept at call {call}");
        }
        let hashed = HASHED.with(|hashed| hashed.replace(0));
        // Each call checks the cut it resumes and keys the one it keeps.
        let bound = (calls as u64) * 2 * (2 * SAMPLE as u64);
        assert!(hashed <= bound, "hashed {hashed} bytes in {calls} calls");
    }

    /// A cut kept for an input holds only for a no shorter input that
    /// starts with it: a debug build panics on one that does not.
    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "must only grow")]
    fn a_kept_cut_panics_on_other_bytes_of_the_same_length() {
        use crate::synth;
        let siz = synth::siz_body([64, 64, 0, 0, 64, 64, 0, 0], &[[7, 1, 1]]);
        let com = |byte: u8| synth::seg(0xFF64, &[0, 1, byte, byte]);
        let cut_short = |byte: u8| {
            let mut bytes = [vec![0xFF, 0x4F], synth::seg(0xFF51, &siz), com(byte)].concat();
            bytes.extend_from_slice(&[0xFF, 0x52, 0x00]);
            bytes
        };
        let options = DecodeOptions::default().with_strict(false);
        let (one, other) = (cut_short(b'a'), cut_short(b'b'));
        assert_eq!(one.len(), other.len());
        let mut kept = HeaderCache::default();
        let first = read_header_kept(&one, &options, Some(&mut kept));
        assert!(matches!(first, Err(Error::Incomplete(_))), "{first:?}");
        assert!(kept.cut.is_some(), "the cut was not kept");
        let _ = read_header_kept(&other, &options, Some(&mut kept));
    }

    /// A read that reaches the metadata after the walks let go of the lists
    /// of the boxes before the codestream ([`jp2::Walks::release_lists`]) is
    /// refused as [`Error::Inconsistent`], not read as a file with none of
    /// those boxes. No call reaches it: only an error that every later read
    /// gives again before the metadata lets go of them.
    #[test]
    fn a_read_without_the_kept_lists_is_refused_as_inconsistent() {
        use crate::synth;
        let siz = synth::siz_body([4, 4, 0, 0, 4, 4, 0, 0], &[[7, 1, 1]]);
        let mut codestream = vec![0xFF, 0x4F];
        codestream.extend(synth::seg(0xFF51, &siz));
        codestream.extend(synth::seg(0xFF52, &synth::cod_body(1, 0, 0, 0)));
        codestream.extend(synth::seg(0xFF5C, &synth::qcd_none_body(2, &[8])));
        codestream.extend(synth::tile_part(0, 0, 1, &[], &[0]));
        codestream.extend([0xFF, 0xD9]);
        let header = [
            synth::ihdr_for(&codestream),
            synth::bx(b"colr", &synth::colr_enum(16)),
        ];
        let options = DecodeOptions::default().with_strict(false);
        // A `jp2h` without a `colr` records none either way: only the count
        // of the boxes the metadata reports tells the read apart.
        let no_colr = [synth::ihdr_for(&codestream)];
        let xml = || vec![synth::bx(b"xml ", b"<a/>")];
        for (header, between) in [
            (&header[..], vec![]),
            (&header[..], xml()),
            (&no_colr[..], xml()),
        ] {
            let bytes = synth::jp2_file(header, &between, &codestream, &[]);
            let mut kept = HeaderCache::default();
            let first = read_header_streamed(&bytes, &options, Some(&mut kept));
            assert!(first.is_ok(), "{first:?}");
            // A repeat read takes what the walk read, with the lists.
            let again = read_header_streamed(&bytes, &options, Some(&mut kept));
            assert_eq!(format!("{again:?}"), format!("{first:?}"));
            kept.jp2.as_deref_mut().expect("walks kept").release_lists();
            let released = read_header_streamed(&bytes, &options, Some(&mut kept));
            assert!(
                matches!(released, Err(Error::Inconsistent(_))),
                "{released:?}"
            );
        }
    }

    /// What a header read keeps is for one area and reduction, and its walk
    /// for the tiles from where it started on: a read under other options
    /// on the same [`HeaderCache`] gives what [`read_header`] gives. The
    /// decoder drops what it keeps on any change of options, so only a read
    /// here can mix them.
    ///
    /// The first file has three tiles of 2048 x 1024 in 1x1 precincts, the
    /// first cut to 400 wide by the image offset: over the precinct cap
    /// under the default sample limit, but not under `Raised(4)`, while the
    /// other two, brought within by their own `COD`, are over it under
    /// both. Under `Raised(4)` the walk starts at tile 1; under the default
    /// it must start at tile 0, which it refuses, and so must a read of the
    /// whole image after a read of tile 1. In the second, of one level, tile
    /// 1's own `COD` has none, which a reduction of 1 refuses.
    #[test]
    fn what_is_kept_is_for_one_area_reduction_and_walk() {
        use crate::synth;
        let check = |bytes: &[u8], sequence: &[DecodeOptions]| {
            let mut kept = HeaderCache::default();
            for (call, options) in sequence.iter().enumerate() {
                let got = read_header_kept(bytes, options, Some(&mut kept));
                let want = read_header(bytes, options);
                assert_eq!(format!("{got:?}"), format!("{want:?}"), "call {call}");
            }
        };
        let lenient = DecodeOptions::default().with_strict(false);
        let mut cod = synth::cod_body(1, 0, 4, 0);
        cod[0] = 1;
        cod.push(0x00);
        let main = [
            synth::seg(0xFF52, &cod),
            synth::seg(0xFF5C, &synth::qcd_none_body(2, &[8])),
        ];
        let rescue = synth::seg(0xFF52, &synth::cod_body(1, 0, 4, 0));
        let grid = [3 * 2048, 1024, 1648, 0, 2048, 1024, 0, 0];
        let narrow_first = tiles_of(
            grid,
            &main,
            |tile| {
                if tile == 0 { vec![] } else { rescue.clone() }
            },
        );
        let refused = read_header(&narrow_first, &lenient);
        assert!(
            matches!(&refused, Err(Error::Limit(limit)) if limit.message().starts_with("tile 0 ")),
            "{refused:?}"
        );
        // On a 32-bit target the caps stop at their floor, so a raised
        // limit does not raise them.
        if cfg!(target_pointer_width = "64") {
            let raised = lenient.clone().with_sample_limit(SampleLimit::Raised(4));
            assert!(read_header(&narrow_first, &raised).is_ok());
            check(&narrow_first, &[raised, lenient.clone()]);
        }
        let tile = lenient.clone().with_region(Region::Tile(1));
        check(&narrow_first, &[tile, lenient.clone()]);

        let mut cod = synth::cod_body(1, 1, 4, 0);
        cod[0] = 1;
        cod.extend([0x00, 0x11]);
        let main = [
            synth::seg(0xFF52, &cod),
            synth::seg(0xFF5C, &synth::qcd_none_body(2, &[8; 4])),
        ];
        let no_levels = [
            synth::seg(0xFF52, &synth::cod_body(1, 0, 4, 0)),
            synth::seg(0xFF5C, &synth::qcd_none_body(2, &[8])),
        ]
        .concat();
        let one_level = synth::seg(0xFF52, &synth::cod_body(1, 1, 4, 0));
        let grid = [2 * 1040, 512, 0, 0, 1040, 512, 0, 0];
        let own_no_levels = tiles_of(grid, &main, |tile| {
            if tile == 1 {
                no_levels.clone()
            } else {
                one_level.clone()
            }
        });
        let reduced = lenient.clone().with_resolution_reduction(1);
        let refused = read_header(&own_no_levels, &reduced);
        assert!(
            matches!(&refused, Err(Error::InvalidOptions(message)) if message.to_string().contains(" in tile 1: ")),
            "{refused:?}"
        );
        assert!(read_header(&own_no_levels, &lenient).is_ok());
        check(&own_no_levels, &[lenient, reduced]);
    }

    /// What a header read keeps is for one input, which grows: a read of
    /// another on the same [`HeaderCache`] gives what [`read_header`] gives.
    /// Each file has two tiles of 1040 x 512 and one level, the main
    /// `COD`'s precincts `precincts`, and in tile 0's first tile-part a `COD`
    /// of maximal precincts or a `COM` of the same length. With 1x1
    /// precincts at the lowest resolution the tiles are over the precinct
    /// cap, so tile 0 is refused without its `COD`.
    ///
    /// The second file of each pair is no shorter than the first and lays
    /// its tile-parts out at the same offsets. Its codestream starts
    /// elsewhere (in a JP2 file) or its main header differs, so what the
    /// first read kept does not hold for it.
    #[test]
    fn what_is_kept_is_for_one_input() {
        use crate::synth;
        let file = |precincts: [u8; 2], rescued: bool| {
            let mut cod = synth::cod_body(1, 1, 4, 0);
            cod[0] = 1;
            cod.extend(precincts);
            let rescue = synth::seg(0xFF52, &synth::cod_body(1, 1, 4, 0));
            let mut comment = vec![0, 1];
            comment.resize(rescue.len() - 4, b'x');
            let comment = synth::seg(0xFF64, &comment);
            assert_eq!(comment.len(), rescue.len());
            let main = [
                synth::seg(0xFF52, &cod),
                synth::seg(0xFF5C, &synth::qcd_none_body(2, &[8; 4])),
            ];
            let grid = [2 * 1040, 512, 0, 0, 1040, 512, 0, 0];
            tiles_of(grid, &main, |tile| match tile {
                0 if !rescued => comment.clone(),
                _ => rescue.clone(),
            })
        };
        let lenient = DecodeOptions::default().with_strict(false);
        let check = |first: &[u8], second: &[u8]| {
            assert!(read_header(first, &lenient).is_ok());
            let want = read_header(second, &lenient);
            assert!(
                matches!(&want, Err(Error::Limit(limit)) if limit.message().starts_with("tile 0 ")),
                "{want:?}"
            );
            let mut kept = HeaderCache::default();
            read_header_kept(first, &lenient, Some(&mut kept)).expect("a header");
            let got = read_header_kept(second, &lenient, Some(&mut kept));
            assert_eq!(format!("{got:?}"), format!("{want:?}"));
        };
        // The same main header, its codestream at another start.
        let over = [0x00, 0x11];
        let refused = file(over, false);
        let jp2 = synth::wrap_jp2_boxes(0x0C, &refused, &[]);
        check(&file(over, true), &jp2);
        // Another main header: one whose tiles are within the caps first.
        check(&file([0x11, 0x11], false), &refused);
        // The fault walk kept by a refusal is for one main header too: tile
        // 0's `COM` turned into an `MCC`, which the walk kept for the first
        // file has passed, under a main `QCD` of one guard bit, not two.
        let mut mcc = refused.clone();
        let at = mcc
            .windows(2)
            .rposition(|code| code == [0xFF, 0x64])
            .expect("the COM");
        mcc[at + 1] = 0x75;
        let qcd = mcc
            .windows(2)
            .position(|code| code == [0xFF, 0x5C])
            .expect("the QCD");
        assert_eq!(mcc[qcd + 4], 2 << 5);
        mcc[qcd + 4] = 1 << 5;
        let want = read_header(&mcc, &lenient);
        assert!(matches!(&want, Err(Error::Unsupported(_))), "{want:?}");
        let mut kept = HeaderCache::default();
        let first = read_header_kept(&refused, &lenient, Some(&mut kept));
        assert!(matches!(first, Err(Error::Limit(_))), "{first:?}");
        let got = read_header_kept(&mcc, &lenient, Some(&mut kept));
        assert_eq!(format!("{got:?}"), format!("{want:?}"));
    }

    /// The count under the largest cap, which a hold of a stop checks
    /// ([`Hold::gives`]), is kept: a call on one byte more, or a second
    /// call, does not count again,
    /// while a change of the reduction does. The file is 1024 tiles of
    /// 16 x 16, each of 1024 components under 5 levels, whose count stops
    /// at its budget under the default cap and meets tile 28's tile-part
    /// fault, then a `colr` of length 0 that passes whatever follows. (On
    /// a 32-bit target the default cap is at the address space already.)
    #[cfg(target_pointer_width = "64")]
    #[test]
    fn the_count_under_the_largest_cap_is_kept() {
        use crate::synth;
        let codestream = budget_then_tile_part_fault();
        let header = [
            synth::ihdr_for(&codestream),
            synth::bx(b"colr", &synth::colr_enum(16)),
        ];
        let mut bytes = synth::jp2_file(&header, &[], &codestream, &[]);
        bytes.extend_from_slice(b"\0\0\0\0colr\x01\0\0\0\0\0\x11");
        let options = DecodeOptions::default().with_strict(false);
        let counts = || LARGEST_COUNTS.with(|counts| counts.replace(0));
        counts();
        let mut kept = HeaderCache::default();
        let mut longer = bytes.clone();
        for call in 0..3 {
            if call == 2 {
                longer.push(0);
            }
            let read = read_header_streamed(&longer, &options, Some(&mut kept));
            assert!(read.is_ok(), "call {call}: {read:?}");
        }
        assert_eq!(counts(), 1);
        // Without a cache each call counts again.
        assert!(read_header_streamed(&longer, &options, None).is_ok());
        assert_eq!(counts(), 1);
        // What was kept is for one reduction, and a change of the
        // selection drops it.
        let reduced = options.clone().with_resolution_reduction(1);
        for _ in 0..2 {
            let read = read_header_streamed(&longer, &reduced, Some(&mut kept));
            assert!(read.is_ok(), "{read:?}");
        }
        assert_eq!(counts(), 1);
        assert!(kept.largest.is_some());
        kept.clear_selection();
        assert!(kept.largest.is_none());
    }

    /// The codestream of [`the_count_under_the_largest_cap_is_kept`]: 1024
    /// tiles of 16 x 16, each of 1024 components under 5 levels, and one
    /// tile-part, tile 28's of index 2, which the decode's parse refuses,
    /// then the `EOC`.
    fn budget_then_tile_part_fault() -> Vec<u8> {
        use crate::synth;
        let siz = synth::siz_body([512, 512, 0, 0, 16, 16, 0, 0], &vec![[7, 1, 1]; 1024]);
        let mut codestream = [vec![0xFF, 0x4F], synth::seg(0xFF51, &siz)].concat();
        codestream.extend(synth::seg(0xFF52, &synth::cod_body(1, 5, 4, 0)));
        codestream.extend(synth::seg(0xFF5C, &synth::qcd_none_body(2, &[9; 16])));
        codestream.extend(synth::tile_part(28, 2, 3, &[], &[]));
        codestream.extend([0xFF, 0xD9]);
        codestream
    }

    /// A count that stops at its budget did not pass on the main header
    /// alone, though no tile it read is over a cap under the main header:
    /// the tiles past the budget are left to the decode's parse, which
    /// reads the tile-parts. Under the default cap each tile of
    /// [`budget_then_tile_part_fault`] is over the bound its size shows,
    /// and within the caps once counted, so the count charges the budget
    /// for each and stops there, over no tile. Under the largest cap its
    /// size shows each within, and the count passes on the main header.
    #[test]
    fn a_count_that_stops_at_its_budget_is_not_on_the_main_header_alone() {
        let bytes = budget_then_tile_part_fault();
        let parsed = codestream::parse_header(&bytes).expect("the main header parses");
        let options = DecodeOptions::default().with_strict(false);
        let selection = window::select(&parsed.header.siz, &options).expect("the selection");
        let cap = samples::cap(&options.sample_limit, bytes.len());
        let count = |cap| {
            let (counted, main_alone) = count_geometry(
                &bytes,
                &parsed,
                &selection,
                0,
                cap,
                false,
                None,
                &mut Faults::default(),
            );
            (format!("{counted:?}"), main_alone)
        };
        assert_eq!(count(cap), ("Ok(false)".to_string(), false));
        #[cfg(target_pointer_width = "64")]
        {
            let largest = samples::Cap {
                allowed: samples::ADDRESSABLE_SAMPLES,
                ..cap
            };
            assert_eq!(count(largest), ("Ok(true)".to_string(), true));
        }
    }

    /// The same as a raw codestream, with a byte more after its `EOC` at
    /// each call: the count under the largest cap is keyed on where the
    /// tile-parts close, not on the length of the input ([`Extent`]), so it
    /// runs once, and each call gives what a read from the start gives.
    /// (`the_answer_kept_for_the_largest_cap_is_for_the_bytes_it_was_counted_on`
    /// holds a codestream that grows to a count at each call.)
    #[cfg(target_pointer_width = "64")]
    #[test]
    fn the_count_under_the_largest_cap_is_kept_past_a_raw_eoc() {
        let mut bytes = budget_then_tile_part_fault();
        let options = DecodeOptions::default().with_strict(false);
        let counts = || LARGEST_COUNTS.with(|counts| counts.replace(0));
        let mut kept = HeaderCache::default();
        counts();
        for call in 0..6 {
            let read = read_header_streamed(&bytes, &options, Some(&mut kept));
            let fresh = read_header_streamed(&bytes, &options, None);
            assert_eq!(format!("{read:?}"), format!("{fresh:?}"), "call {call}");
            // The stop is held, as in the JP2 file.
            assert!(read.is_ok(), "call {call}: {read:?}");
            bytes.push(call);
        }
        // One count kept over the calls, and one for each read from the
        // start.
        assert_eq!(counts(), 1 + 6);
    }

    /// Read `whole` cut at each byte, in turn on one cache under `options`,
    /// and check each call gives what a read from the start gives. Returns
    /// the counts under the largest cap over the cache, and, for each cut,
    /// whether the call held a fault of the tile-parts that a read giving
    /// every error gives ([`read_header`]), and whether it gave an error
    /// other than an incomplete main header.
    #[cfg(target_pointer_width = "64")]
    fn every_cut(whole: &[u8], options: &DecodeOptions) -> (u64, Vec<(bool, bool)>) {
        let counts = || LARGEST_COUNTS.with(|counts| counts.replace(0));
        let mut kept = HeaderCache::default();
        let mut kept_counts = 0;
        let mut calls = Vec::new();
        for cut in 0..=whole.len() {
            let bytes = &whole[..cut];
            counts();
            let read = read_header_streamed(bytes, options, Some(&mut kept));
            kept_counts += counts();
            let fresh = read_header_streamed(bytes, options, None);
            assert_eq!(format!("{read:?}"), format!("{fresh:?}"), "cut {cut}");
            let every = read_header(bytes, options);
            calls.push((
                read.is_ok() && matches!(every, Err(Error::Codestream(_))),
                read.is_err() && !matches!(read, Err(Error::Incomplete(_))),
            ));
        }
        (kept_counts, calls)
    }

    /// Two tiles of 1024 x 1024 under the main header's precincts of 1 x 1,
    /// over the precinct cap under the default limit but not at the samples
    /// the target can address. Tile 0's tile-part has no `COD`, and tile
    /// 1's, which the decode's parse refuses, is of index 2. Then the
    /// `EOC`.
    #[cfg(target_pointer_width = "64")]
    fn over_the_default_cap_then_tile_part_fault() -> Vec<u8> {
        use crate::synth;
        let siz = synth::siz_body([2048, 1024, 0, 0, 1024, 1024, 0, 0], &[[7, 1, 1]]);
        let mut cod = synth::cod_body(1, 0, 4, 0);
        cod[0] = 1;
        cod.push(0x00);
        [
            vec![0xFF, 0x4F],
            synth::seg(0xFF51, &siz),
            synth::seg(0xFF52, &cod),
            synth::seg(0xFF5C, &synth::qcd_none_body(2, &[8])),
            synth::tile_part(0, 0, 1, &[], &[]),
            synth::tile_part(1, 2, 3, &[], &[]),
            vec![0xFF, 0xD9],
        ]
        .concat()
    }

    /// [`over_the_default_cap_then_tile_part_fault`] cut at each byte, read
    /// in turn on one cache. Under the largest cap no tile is over a cap
    /// under the main header, so the count reads no tile-part and passes on
    /// the main header alone. It runs once over the calls, though the
    /// tile-parts do not close until the `EOC`, and each call holds the
    /// fault once it is whole, as a read from the start does.
    #[cfg(target_pointer_width = "64")]
    #[test]
    fn the_count_under_the_largest_cap_on_the_main_header_alone_runs_once() {
        let whole = over_the_default_cap_then_tile_part_fault();
        let options = DecodeOptions::default().with_strict(false);
        let (counts, calls) = every_cut(&whole, &options);
        assert_eq!(counts, 1);
        let held = calls.iter().filter(|&&(held, _)| held).count();
        assert!(held > 1, "{held} held");
        assert!(calls.iter().all(|&(_, given)| !given));
    }

    /// Two tiles of 2^26 x 2^26 and one of 1 x 2^26, the first two over the
    /// precinct cap at the samples the target can address under the main
    /// header's precincts of 1 x 1. Tile 0's tile-part brings it within
    /// that cap by its own `COD`, but not within the default cap. Then
    /// tile 2's tile-part, which the decode's parse refuses, then tile 1's,
    /// with no `COD`, then the `EOC`.
    #[cfg(target_pointer_width = "64")]
    fn largest_cap_reads_the_tile_parts() -> Vec<u8> {
        use crate::synth;
        let side = 1 << 26;
        let siz = synth::siz_body([2 * side + 1, side, 0, 0, side, side, 0, 0], &[[7, 1, 1]]);
        let mut cod = synth::cod_body(1, 0, 4, 0);
        cod[0] = 1;
        cod.push(0x00);
        let own = synth::seg(0xFF52, &synth::cod_body(1, 0, 0, 0));
        [
            vec![0xFF, 0x4F],
            synth::seg(0xFF51, &siz),
            synth::seg(0xFF52, &cod),
            synth::seg(0xFF5C, &synth::qcd_none_body(2, &[8])),
            synth::tile_part(0, 0, 1, &own, &[]),
            synth::tile_part(2, 2, 3, &[], &[]),
            synth::tile_part(1, 0, 1, &[], &[]),
            vec![0xFF, 0xD9],
        ]
        .concat()
    }

    /// [`largest_cap_reads_the_tile_parts`] through a window on tiles 0
    /// and 1, cut at each byte and read in turn on one cache. The count
    /// under the largest cap reads the tile-parts, so it runs again at each
    /// call, keyed on the length until the `EOC` ([`Extent::Open`]). The
    /// fault is held until tile 1's tile-part is whole, which the count
    /// under the largest cap refuses too, so it is given from there. Each
    /// call gives what a read from the start gives: a count kept past its
    /// extent would hold the fault on.
    #[cfg(target_pointer_width = "64")]
    #[test]
    fn the_count_under_the_largest_cap_that_reads_the_tile_parts_runs_again() {
        let whole = largest_cap_reads_the_tile_parts();
        let side = 1 << 26;
        let window = Window::new(side - 1, 0, side + 1, 1);
        let options = DecodeOptions::default()
            .with_strict(false)
            .with_region(Region::Window(window))
            .with_sample_limit(SampleLimit::Raised(1 << 25));
        let (counts, calls) = every_cut(&whole, &options);
        let held = calls.iter().filter(|&&(held, _)| held).count();
        let given = calls.iter().filter(|&&(_, given)| given).count();
        assert!(held > 1, "{held} held");
        // A count at each call that holds or gives the fault.
        assert_eq!(counts, (held + given) as u64);
        // Held, then given at each cut from tile 1's tile-part on.
        let first_given = calls.iter().position(|&(_, given)| given);
        let first_given = first_given.expect("a cut that gives the fault");
        assert!(calls[..first_given].iter().any(|&(held, _)| held));
        assert!(calls[first_given..].iter().all(|&(_, given)| given));
    }

    /// The walk [`HeaderCache::extent`] keeps is for one codestream start,
    /// first `SOT` and an input that only grows. Kept over a codestream
    /// that breaks that in a way its key shows, it starts again: one at
    /// another start, one whose first `SOT` is elsewhere, and a shorter
    /// one, each read after a codestream whose `EOC` is elsewhere, give
    /// what a fresh cache gives.
    #[test]
    fn the_walk_to_the_codestream_end_starts_again_for_another_codestream() {
        use crate::synth;
        let siz = synth::siz_body([16, 8, 0, 0, 8, 8, 0, 0], &[[7, 1, 1]]);
        let codestream = |comment: bool, data: usize| {
            let mut out = [
                vec![0xFF, 0x4F],
                synth::seg(0xFF51, &siz),
                synth::seg(0xFF52, &synth::cod_body(1, 0, 0, 0)),
                synth::seg(0xFF5C, &synth::qcd_none_body(0, &[8])),
            ]
            .concat();
            if comment {
                out.extend(synth::seg(0xFF64, &[0, 1, b'a', b'b']));
            }
            let sot = out.len();
            for tile in 0..2 {
                out.extend(synth::tile_part(tile, 0, 1, &[], &vec![0; data]));
            }
            out.extend_from_slice(&[0xFF, 0xD9]);
            (out, sot)
        };
        let (short, sot) = codestream(false, 2);
        let (long, _) = codestream(false, 9);
        let (other, other_sot) = codestream(true, 9);
        assert_ne!(sot, other_sot);
        let cases = [
            ((0, &short, sot), (4, &long, sot)),
            ((0, &short, sot), (0, &other, other_sot)),
            ((0, &long, sot), (0, &short, sot)),
        ];
        for (index, ((start, first, first_sot), (then_start, then, then_sot))) in
            cases.into_iter().enumerate()
        {
            let mut cache = HeaderCache::default();
            cache.extent(start, first, first_sot);
            let fresh = HeaderCache::default().extent(then_start, then, then_sot);
            assert_eq!(
                cache.extent(then_start, then, then_sot),
                fresh,
                "case {index}"
            );
        }
    }
}
