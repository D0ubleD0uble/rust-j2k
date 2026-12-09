//! Stage 5 — inverse discrete wavelet transform (ISO/IEC 15444-1 Annex F).
//!
//! Reconstructs the image from its subbands, one resolution level at a time:
//! each level combines LL with HL/LH/HH into the next-larger LL until the full
//! image remains. Two filter banks, both via the lifting scheme:
//!
//! - **5/3 reversible** (F.3.8.2) — integer lifting, must be bit-exact (it is
//!   the lossless path).
//! - **9/7 irreversible** (F.3.8.1) — floating-point lifting with the four
//!   lifting coefficients and the two scaling constants.
//!
//! Both use whole-sample symmetric (mirror) extension at boundaries (F.3.6).
//!
//! ## The 1-D kernel contract
//!
//! Each filter has two kernels, with the same arithmetic in the same order.
//!
//! - The column kernels work on columns already in image order (the array
//!   the standard calls `a(i)` after the implicit deinterleave), in place.
//!   One kind lifts every column of a row-major grid at once: each lifting
//!   step updates a whole row from the two rows beside it, which it does not
//!   write, so the loop runs along the row and vectorizes. The other takes
//!   `L` columns copied out as a slice of `[T; L]`, one entry per index, and
//!   runs the same arithmetic on each lane; it serves grids too narrow for
//!   whole rows to pay, eight columns per batch so the compiler can vectorize
//!   across them.
//! - The row kernels take one row *split* by index parity, its even-index
//!   samples and its odd-index samples as two slices, and lift them in place.
//!   Each lifting step updates one slice from the other, which it does not
//!   write, so the loop runs over contiguous samples and vectorizes along the
//!   row. The driver interleaves the two slices afterwards.
//!
//! The mirror extension reaches only one sample past either end, so the
//! kernels apply it at the first and last sample and index directly elsewhere.
//!
//! Which index holds a low-pass coefficient depends on where the row *starts*.
//! A sample is low-pass when its coordinate on the tile-component grid is even,
//! so a row beginning at an odd coordinate begins on a high-pass sample and
//! every parity flips. Both kernels take that starting parity as `cas` — the
//! name OpenJPEG gives it. A single tile at the canvas origin is always even,
//! which is why the decoder could assume it until tiling landed; a tile further
//! along the grid, or a sub-sampled component, produces odd origins routinely.
//!
//! ## The 2-D driver
//!
//! [`inverse`] drives those kernels over the subband layout in [`SubbandCoeffs`].
//! Per resolution level (coarsest first) it copies the four subbands into one
//! grid as four blocks — LL top left, HL top right, LH bottom left, HH bottom
//! right — then runs the 1-D synthesis across every row and down every column,
//! interleaving each row and column by the ISO `(xob, yob)` parity: LL to the
//! low-pass row and column, HL to the low-pass row and high-pass column, LH
//! the reverse, HH to both high-pass. A row is lifted as its two halves and
//! interleaved after. On a grid at least `WHOLE_ROWS` wide each row is
//! written to its row in image order and the columns are then lifted in
//! place, a whole row at a time; on a narrower one the rows stay in block
//! order and the columns are lifted in batches, interleaved as they are
//! copied out. The merged grid is the next finer level's LL; after the last
//! level it is the full-resolution raster of that tile-component (pre level-shift), which
//! [`crate::image::Canvas`] places into the image.
//!
//! A decode window that needs only part of a tile-component runs the same
//! kernels over only the samples it needs ([`inverse_window`]); the
//! [`Footprint`] it needs also tells Tier-1 which code-blocks to skip.

use crate::Result;
use crate::codestream::MainHeader;
use crate::codestream::markers::Transform;
use crate::image::blit;
use crate::pipeline::{Band, Bands, DetailBands, Samples, SubbandCoeffs};
use std::ops::Range;

mod partial;

pub(crate) use partial::{Footprint, inverse_window};

/// 9/7 lifting coefficients (ISO/IEC 15444-1 Table F.4): the two predict
/// (`ALPHA`, `GAMMA`) and two update (`BETA`, `DELTA`) factors.
/// Each value is the nearest `f32` to the ISO constant (the lifting runs in
/// `f32`, matching OpenJPEG's reconstruction precision).
const ALPHA: f32 = -1.586_134_3;
const BETA: f32 = -0.052_980_117;
const GAMMA: f32 = 0.882_911_1;
const DELTA: f32 = 0.443_506_87;
/// 9/7 scaling constant `K` (Table F.4). On the inverse the low-pass samples
/// are scaled by `K` and the high-pass samples by its reciprocal.
const K: f32 = 1.230_174_1;

/// Inverse-transform all resolution levels into the final raster of samples
/// (pre level-shift), driven by the COD transform choice and decomposition
/// level count. Output is row-major, `width * height` of the full resolution.
///
/// The [`SubbandCoeffs`] arm fixes the arithmetic: reversible 5/3 reconstructs
/// in exact integers, irreversible 9/7 in `f32`. Both must agree with the COD
/// transform (checked in debug builds).
pub fn inverse(header: &MainHeader, comp: usize, coeffs: SubbandCoeffs) -> Result<Samples> {
    match coeffs {
        SubbandCoeffs::Reversible(bands) => {
            let coding = &header.components[comp].coding;
            debug_assert_eq!(coding.transform, Transform::Reversible53);
            // `<=`: under a resolution reduction the pyramid arrives with its
            // finest levels already dropped; the synthesis just stops early.
            debug_assert!(bands.levels.len() <= coding.decomposition_levels as usize);
            Ok(Samples::Reversible(reconstruct::<Reversible53>(bands).data))
        }
        SubbandCoeffs::Irreversible(bands) => {
            let coding = &header.components[comp].coding;
            debug_assert_eq!(coding.transform, Transform::Irreversible97);
            debug_assert!(bands.levels.len() <= coding.decomposition_levels as usize);
            Ok(Samples::Irreversible(
                reconstruct::<Irreversible97>(bands).data,
            ))
        }
    }
}

/// A 1-D synthesis filter. [`Synthesis::inverse_rows`] runs it down columns
/// of a grid, lifting whole rows at a time; [`Synthesis::inverse_split`] runs
/// it over one row split by index parity.
trait Synthesis {
    type Sample: Copy + Default;
    /// The filter down each column in `columns` of the row-major `grid`,
    /// `width` samples wide, in place. The grid's first row has the parity
    /// `cas`. The samples outside `columns` are left as they are.
    fn inverse_rows(grid: &mut [Self::Sample], width: usize, columns: Range<usize>, cas: usize);
    /// The filter over `L` signals in lockstep, `signals[i][k]` being sample
    /// `i` of signal `k`, at least two samples long, in place, a sweep per
    /// lifting step. The first sample has the parity `cas`.
    fn lift_lanes<const L: usize>(signals: &mut [[Self::Sample; L]], cas: usize);
    /// The same filter over one signal held as its even-index samples `even`
    /// and its odd-index samples `odd` (see [`lift_split`]).
    fn inverse_split(even: &mut [Self::Sample], odd: &mut [Self::Sample], cas: usize);
}

/// The reversible 5/3 filter, [`inverse_5_3_rows`].
struct Reversible53;

impl Synthesis for Reversible53 {
    type Sample = i32;
    fn inverse_rows(grid: &mut [i32], width: usize, columns: Range<usize>, cas: usize) {
        inverse_5_3_rows(grid, width, columns, cas);
    }
    fn lift_lanes<const L: usize>(signals: &mut [[i32; L]], cas: usize) {
        inverse_5_3_lanes(signals, cas);
    }
    fn inverse_split(even: &mut [i32], odd: &mut [i32], cas: usize) {
        inverse_5_3_split(even, odd, cas);
    }
}

/// The irreversible 9/7 filter, [`inverse_9_7_rows`].
struct Irreversible97;

impl Synthesis for Irreversible97 {
    type Sample = f32;
    fn inverse_rows(grid: &mut [f32], width: usize, columns: Range<usize>, cas: usize) {
        inverse_9_7_rows(grid, width, columns, cas);
    }
    fn lift_lanes<const L: usize>(signals: &mut [[f32; L]], cas: usize) {
        inverse_9_7_lanes(signals, cas);
    }
    fn inverse_split(even: &mut [f32], odd: &mut [f32], cas: usize) {
        inverse_9_7_split(even, odd, cas);
    }
}

/// Merge the subband pyramid into the full-resolution band, coarsest level
/// first. Each level combines the running LL with its three detail bands via
/// the filter `S` and becomes the next level's LL.
///
/// Each level's bands are consumed as they are merged, so the coarser levels'
/// buffers are freed before the finer levels are built.
fn reconstruct<S: Synthesis>(bands: Bands<S::Sample>) -> Band<S::Sample> {
    let mut ll = bands.ll;
    for detail in bands.levels {
        ll = merge_level::<S>(ll, detail);
    }
    ll
}

/// One resolution level: merge `ll` and the three detail bands, interleaved by
/// their `(xob, yob)` parity, through the 1-D inverse across each row and down
/// each column. Returns the reconstructed (next finer) LL.
///
/// The level's own coordinate frame is recovered from the band origins. For a
/// resolution spanning `[u0, u1)` horizontally, ISO Eq. B-15 puts the low-pass
/// band at `ceil(u0 / 2)` and the high-pass band at `floor(u0 / 2)`, so
///
/// ```text
/// ll.origin.x + hl.origin.x == ceil(u0 / 2) + floor(u0 / 2) == u0
/// ```
///
/// and likewise `ll.origin.y + lh.origin.y == v0`. That is what makes each level
/// self-describing: nothing has to thread the tile's geometry down here.
///
/// ## Memory
///
/// The four bands hold the level's `width * height` samples. The grid starts
/// as zeroed memory, which the operating system maps a page at a time as it
/// is first written when the allocator takes fresh pages for it, as it does
/// for a large grid. The bands are copied into the grid as four blocks, each
/// freed once it is copied, so the bands and the grid peak at the level's
/// size plus its largest band. LL is the largest, a quarter of the level
/// rounded up to whole rows and columns, so the peak is about 1.25 times the
/// level's size. Reading the bands straight into the interleave instead would
/// keep LL and HL alive until the whole top half of the grid is written, and
/// peak at 1.5 times. So would copying the bands' rows straight to their
/// interleaved rows on a grid whose rows are shorter than a page: each band
/// would then write to every page of the grid while the others are alive.
///
/// The passes size their buffers after the copy and free them as they end:
///
/// - On a grid at least [`WHOLE_ROWS`] wide, the row pass holds two rows,
///   `2 * width` samples, and one bit a row, and the column pass lifts the
///   grid in place and holds nothing.
/// - On a narrower grid, the row pass holds one row, `width` samples, and
///   the column pass the buffers of [`column_batches`]: a batch of [`LANES`]
///   columns, `LANES * height` samples, only when the grid is at least
///   `2 * LANES` wide, so the batch is at most half the grid. The columns
///   after the last full batch, or all of them on a grid narrower than
///   `2 * LANES`, go one at a time through a buffer of `height` samples,
///   allocated after the batch buffer is freed. That is the whole grid at
///   width 1 and half of it at width 2.
///
/// The level's peak is the grid plus the largest of these: the largest band,
/// the row buffers, or the column buffers.
fn merge_level<S: Synthesis>(
    ll: Band<S::Sample>,
    detail: DetailBands<S::Sample>,
) -> Band<S::Sample> {
    let DetailBands { hl, lh, hh } = detail;
    // The four bands tile the resolution: LL/LH share the low-pass column count,
    // HL/HH the high-pass count; LL/HL share the low-pass row count, LH/HH the
    // high-pass count.
    debug_assert_eq!(hl.height, ll.height);
    debug_assert_eq!(lh.width, ll.width);
    debug_assert_eq!(hh.width, hl.width);
    debug_assert_eq!(hh.height, lh.height);

    let (u0, v0) = (ll.origin.0 + hl.origin.0, ll.origin.1 + lh.origin.1);
    // The interleave parity, OpenJPEG's `cas`: with an even origin the row
    // starts on a low-pass sample and the low-pass band lands on the even
    // columns, and with an odd origin every one of those roles flips. A single
    // tile at the canvas origin is always even — which is why this could be
    // assumed until tiles landed — but a tile further along the grid, or a
    // sub-sampled component, puts subbands at odd origins routinely.
    let (cas_x, cas_y) = ((u0 & 1) as usize, (v0 & 1) as usize);

    // Low-pass counts: the columns and rows that come from LL.
    let (low_x, low_y) = (ll.width, ll.height);
    let width = ll.width + hl.width;
    let height = ll.height + lh.height;
    // A level with no samples has nothing to interleave or lift, and a level
    // of one low-pass sample (even origin on both axes) passes through both
    // 1-D kernels unchanged. Most resolutions of a tile of a few samples are
    // like this, so they skip the grid and its buffers.
    if width == 0 || height == 0 {
        return Band {
            origin: (u0, v0),
            width,
            height,
            data: Vec::new(),
        };
    }
    if (low_x, low_y, width, height) == (1, 1, 1, 1) && cas_x == 0 && cas_y == 0 {
        return Band {
            origin: (u0, v0),
            width,
            height,
            data: ll.data,
        };
    }
    let mut grid = vec![S::Sample::default(); width * height];
    for (band, left, top) in [
        (ll, 0, 0),
        (hl, low_x, 0),
        (lh, 0, low_y),
        (hh, low_x, low_y),
    ] {
        blit(&mut grid, width, &band.data, band.width, left, top);
    }

    // Synthesis is separable, but the 5/3 integer lifting rounds, so the two
    // passes do not commute: match OpenJPEG's order — horizontal (rows) first,
    // then vertical (columns) — so the reversible path is bit-exact.
    //
    // A resolution can be *empty* on an axis: a one-sample-wide
    // tile-component at an odd origin has `ceil(u0/2) == ceil(u1/2)`, so its
    // low-pass band holds nothing and a coarse enough resolution collapses to
    // zero columns. Legal input — a narrow edge tile with enough decomposition
    // levels reaches it. Such a level returned above.
    let geometry = Level {
        width,
        low_x,
        low_y,
        cas_x,
        cas_y,
    };
    if width >= WHOLE_ROWS {
        whole_row_passes::<S>(&mut grid, &geometry);
    } else {
        batch_passes::<S>(&mut grid, &geometry);
    }

    Band {
        origin: (u0, v0),
        width,
        height,
        data: grid,
    }
}

/// The shape of one level's grid for its two passes: `width` samples wide,
/// with `low_x` low-pass columns on the left of each row and, in block order,
/// `low_y` low-pass rows on top; `cas_x` and `cas_y` are the parities of the
/// image's first column and row.
struct Level {
    width: usize,
    low_x: usize,
    low_y: usize,
    cas_x: usize,
    cas_y: usize,
}

impl Level {
    /// Lift one row of the grid, in block layout across, in place, and write
    /// it interleaved to `out`. The row holds its low-pass samples on the
    /// left and its high-pass samples on the right, which are the two halves
    /// the split kernel lifts.
    #[inline(always)]
    fn lift_row<S: Synthesis>(&self, row: &mut [S::Sample], out: &mut [S::Sample]) {
        let (low, high) = row.split_at_mut(self.low_x);
        let (even, odd) = if self.cas_x == 0 {
            (low, high)
        } else {
            (high, low)
        };
        S::inverse_split(even, odd, self.cas_x);
        interleave(out, even, odd);
    }
}

/// The passes of [`merge_level`] on a grid at least [`WHOLE_ROWS`] wide: the
/// row pass also puts the rows in image order ([`rows_in_order`]), so the
/// column pass lifts the grid in place, a whole row at a time.
fn whole_row_passes<S: Synthesis>(grid: &mut [S::Sample], level: &Level) {
    rows_in_order(grid, level.width, level.low_y, level.cas_y, |row, out| {
        level.lift_row::<S>(row, out)
    });
    S::inverse_rows(grid, level.width, 0..level.width, level.cas_y);
}

/// The passes of [`merge_level`] on a grid narrower than [`WHOLE_ROWS`]: the
/// rows stay in block order, and the column pass interleaves them as it
/// gathers each batch of columns ([`column_batches`]).
fn batch_passes<S: Synthesis>(grid: &mut [S::Sample], level: &Level) {
    let &Level {
        width,
        low_x,
        low_y,
        cas_x,
        cas_y,
    } = level;
    let split = |row: &mut [S::Sample]| {
        let (low, high) = row.split_at_mut(low_x);
        let (even, odd) = if cas_x == 0 { (low, high) } else { (high, low) };
        S::inverse_split(even, odd, cas_x);
    };
    if width == 1 {
        // A row of one sample is its own interleave, so the split kernel
        // lifts it in place with no copy.
        grid.chunks_exact_mut(1).for_each(split);
    } else {
        let mut line = vec![S::Sample::default(); width];
        for row in grid.chunks_exact_mut(width) {
            let (low, high) = row.split_at_mut(low_x);
            let (even, odd) = if cas_x == 0 { (low, high) } else { (high, low) };
            S::inverse_split(even, odd, cas_x);
            interleave(&mut line, even, odd);
            row.copy_from_slice(&line);
        }
    }
    column_batches::<S>(grid, width, 0..width, cas_y, |p| image_row(p, low_y, cas_y));
}

/// The row pass of [`merge_level`]: run `lift` on every row of `grid`, `width`
/// wide, and move the rows from block order to image order.
///
/// `lift(row, out)` lifts one row of the grid in place and writes the
/// reconstructed row to `out`. The grid holds its rows in block order: the
/// `low_y` low-pass rows first, then the high-pass rows. Low-pass row `r`
/// belongs at image row `2 * r + cas_y`, and high-pass row `r` at
/// `2 * r + 1 - cas_y`.
///
/// Each row is lifted once, and its result goes straight to its image row:
/// before it is overwritten, the row already there is lifted into the second
/// buffer, and its result goes on to its own image row in turn, until the
/// chain comes back to where it started. So the rows reach image order with
/// the one copy back that the row pass makes anyway.
fn rows_in_order<T: Copy + Default>(
    grid: &mut [T],
    width: usize,
    low_y: usize,
    cas_y: usize,
    lift: impl Fn(&mut [T], &mut [T]),
) {
    let height = grid.len() / width;
    let mut line = vec![T::default(); width];
    let mut next = vec![T::default(); width];
    // One bit per row: set once its image row holds its lifted result.
    let mut placed = vec![0u64; height.div_ceil(64)];
    for start in 0..height {
        if (placed[start / 64] >> (start % 64)) & 1 == 1 {
            continue;
        }
        lift(&mut grid[start * width..(start + 1) * width], &mut line);
        let mut from = start;
        loop {
            let to = image_row(from, low_y, cas_y);
            placed[to / 64] |= 1 << (to % 64);
            let row = &mut grid[to * width..(to + 1) * width];
            if to != start {
                lift(row, &mut next);
            }
            row.copy_from_slice(&line);
            if to == start {
                break;
            }
            std::mem::swap(&mut line, &mut next);
            from = to;
        }
    }
}

/// The image row of row `r` of a grid in block order: the `low_y` low-pass
/// rows first, then the high-pass rows, where the image's first row has the
/// parity `cas_y`.
fn image_row(r: usize, low_y: usize, cas_y: usize) -> usize {
    if r < low_y {
        2 * r + cas_y
    } else {
        2 * (r - low_y) + 1 - cas_y
    }
}

/// Write `even` to the even indices of `out` and `odd` to the odd ones.
/// `out` holds `even.len() + odd.len()` samples, and `even` has as many as
/// `odd` or one more.
fn interleave<T: Copy>(out: &mut [T], even: &[T], odd: &[T]) {
    debug_assert_eq!(out.len(), even.len() + odd.len());
    for (pair, (&e, &o)) in out.chunks_exact_mut(2).zip(even.iter().zip(odd)) {
        pair[0] = e;
        pair[1] = o;
    }
    if even.len() > odd.len() {
        out[out.len() - 1] = even[even.len() - 1];
    }
}

/// Row `i` of the row-major `grid`, `width` wide, to write, with rows `left`
/// and `right` to read. Neither of those is row `i`; they may be the same row.
fn row_and_neighbors<T>(
    grid: &mut [T],
    width: usize,
    i: usize,
    left: usize,
    right: usize,
) -> (&mut [T], &[T], &[T]) {
    debug_assert!(left != i && right != i);
    let (before, rest) = grid.split_at_mut(i * width);
    let (target, after) = rest.split_at_mut(width);
    let (before, after) = (&*before, &*after);
    let row = |j: usize| {
        if j < i {
            &before[j * width..(j + 1) * width]
        } else {
            &after[(j - i - 1) * width..(j - i) * width]
        }
    };
    (target, row(left), row(right))
}

/// The lifting steps of a 1-D filter down each column in `columns` of the
/// row-major `grid`, `width` wide, in place, a whole row at a time. The grid
/// holds at least two rows; its first row has the parity `cas`, so row `i` is
/// low-pass when `i ≡ cas (mod 2)`.
///
/// `prepare` runs once on each row before any step reads it, with `true` for
/// a low-pass row. Then `step(s, target, left, right)` runs step `s` of
/// `steps` on every row it updates: the low-pass rows for even `s`, the
/// high-pass rows for odd `s`. `left` and `right` are the rows above and
/// below `target` after step `s - 1`.
///
/// The neighbors come from whole-sample symmetric (mirror) extension (ISO/IEC
/// 15444-1 F.3.6), which reflects about the edge rows without repeating them.
/// A lifting step reaches only one row past either edge: at row 0 the row
/// above, `-1`, mirrors to `1`, and at row `n - 1` the row below, `n`, mirrors
/// to `n - 2`.
///
/// The steps run in one sweep down the grid rather than one sweep per step,
/// so the rows a step works on are still in cache from the step before. Step
/// `s` runs on row `front - s - 1` as the sweep reaches row `front`, after
/// `prepare` on row `front` and the steps before `s`. By then the rows beside
/// it have had step `s - 1`, the one below in this same round, and neither
/// has had step `s + 1` yet, which comes two rounds later for the row below
/// and after step `s` in this round for the row above. Each step so reads its
/// neighbors in the state one sweep per step would give it, and the result is
/// the same sample for sample.
#[inline(always)]
fn lift_rows<T: Copy>(
    grid: &mut [T],
    width: usize,
    columns: Range<usize>,
    cas: usize,
    steps: usize,
    prepare: impl Fn(&mut [T], bool),
    step: impl Fn(usize, &mut [T], &[T], &[T]),
) {
    let n = grid.len() / width;
    debug_assert!(n >= 2 && cas <= 1 && columns.end <= width);
    for front in 0..n + steps {
        if front < n {
            let row = &mut grid[front * width..(front + 1) * width];
            prepare(&mut row[columns.clone()], front % 2 == cas);
        }
        for s in 0..steps {
            let Some(i) = front.checked_sub(s + 1) else {
                break;
            };
            if i >= n || i % 2 != (cas + s) % 2 {
                continue;
            }
            let left = if i == 0 { 1 } else { i - 1 };
            let right = if i + 1 == n { n - 2 } else { i + 1 };
            let (target, left, right) = row_and_neighbors(grid, width, i, left, right);
            step(
                s,
                &mut target[columns.clone()],
                &left[columns.clone()],
                &right[columns.clone()],
            );
        }
    }
}

/// `target[k] = step(target[k], left[k], right[k])` for every `k`.
///
/// `left` and `right` are cut to the length of `target` and indexed by
/// position. Written so, the compiler vectorizes the loop, the 5/3 steps'
/// `i64` sums and saturation included; as a three-way `zip` it leaves both
/// filters' loops scalar or poorly vectorized (measured on rustc 1.100).
#[inline(always)]
fn lift_row<T: Copy>(target: &mut [T], left: &[T], right: &[T], step: impl Fn(T, T, T) -> T) {
    let n = target.len();
    let (left, right) = (&left[..n], &right[..n]);
    for (k, t) in target.iter_mut().enumerate() {
        *t = step(*t, left[k], right[k]);
    }
}

/// The inverse 5/3 update step (F.3.8.2), which the low-pass samples take
/// first.
///
/// The lifting sums run in `i64`: Tier-1 admits double-scale magnitudes near
/// `2^30`, so on a hostile codestream `left + right` (of already-lifted
/// samples) and the `±` on the target can leave `i32` — a debug build would
/// panic on the overflow. Saturating back preserves bit-exactness for every
/// in-range (legal) input, exactly as [`crate::mct`] does for RCT.
#[inline(always)]
fn update_5_3(t: i32, left: i32, right: i32) -> i32 {
    crate::mct::saturate(t as i64 - ((left as i64 + right as i64 + 2) >> 2))
}

/// The inverse 5/3 predict step (F.3.8.2), which the high-pass samples take
/// second.
#[inline(always)]
fn predict_5_3(t: i32, left: i32, right: i32) -> i32 {
    crate::mct::saturate(t as i64 + ((left as i64 + right as i64) >> 1))
}

/// One-dimensional inverse 5/3 reversible lifting (F.3.8.2) down each column
/// in `columns` of `grid`, as [`Synthesis::inverse_rows`]: undo the update
/// step on the low-pass samples first, then the predict step on the
/// high-pass samples, the forward order reversed. Exact integer arithmetic:
/// the arithmetic right shifts floor toward negative infinity, matching the
/// standard's `floor` even for negative operands.
fn inverse_5_3_rows(grid: &mut [i32], width: usize, columns: Range<usize>, cas: usize) {
    let n = grid.len().checked_div(width).unwrap_or(0);
    // A lone low-pass sample passes through; a lone high-pass sample is halved
    // (F.3.8.2.1's single-sample case, `tiledp[0] /= 2` in `opj_idwt53_h`). The
    // truncating division is the reference's, not a floor: `/ 2`, not `>> 1`.
    if n <= 1 {
        if n == 1 && cas == 1 {
            for v in &mut grid[columns] {
                *v /= 2;
            }
        }
        return;
    }
    lift_rows(
        grid,
        width,
        columns,
        cas,
        2,
        |_, _| {},
        |s, target, left, right| {
            if s == 0 {
                lift_row(target, left, right, update_5_3);
            } else {
                lift_row(target, left, right, predict_5_3);
            }
        },
    );
}

/// One-dimensional inverse 9/7 irreversible lifting (F.3.8.1) down each
/// column in `columns` of `grid`, as [`Synthesis::inverse_rows`]: undo the
/// scaling, then the two update/predict lifting pairs in reverse order (`δ`
/// update, `γ` predict, `β` update, `α` predict).
fn inverse_9_7_rows(grid: &mut [f32], width: usize, columns: Range<usize>, cas: usize) {
    let n = grid.len().checked_div(width).unwrap_or(0);
    // A single sample passes through unchanged whichever band it belongs to —
    // `opj_v8dwt_decode`'s two early returns, which cover `sn <= 1, dn == 0`
    // (a lone low-pass sample) and `sn == 0, dn <= 1` (a lone high-pass one).
    // The 5/3 kernel halves the lone high-pass sample and this one does not:
    // that asymmetry is the reference's, and it survives here because deviating
    // from OpenJPEG needs proof, which no reading of F.3.8.1 supplies.
    if n <= 1 {
        return;
    }
    // Undo scaling: low-pass by K, high-pass by 2/K. The extra factor of two
    // over the ISO `1/K` carries the subband gain, which dequantization leaves
    // out of the step (see [`crate::quant`]): every high-pass filtering
    // contributes one gain doubling here, so a coefficient is scaled by exactly
    // `2^(number of times it is high-pass)` rather than by a fixed `2^gain`.
    // For an ordinary tile-component the two agree, but they diverge once a
    // coarse resolution is empty, where the high-pass count no longer equals the
    // nominal gain (#126). Written `2.0 * (1/K)` so the doubling is exact and
    // the ordinary case stays bit-for-bit identical to the old form.
    let two_inv_k = 2.0 * (1.0 / K);
    // Each lifting step adjusts one parity using its two immediate neighbors
    // of the other parity:
    //   s'_n   = s_n  - δ(d_{n-1} + d_n)
    //   d'_n   = d_n  - γ(s'_n + s'_{n+1})
    //   x_2n   = s'_n - β(d'_{n-1} + d'_n)
    //   x_2n+1 = d'_n - α(x_2n + x_2n+2)
    let coeffs = [-DELTA, -GAMMA, -BETA, -ALPHA];
    lift_rows(
        grid,
        width,
        columns,
        cas,
        coeffs.len(),
        |row, low| {
            let scale = if low { K } else { two_inv_k };
            for v in row {
                *v *= scale;
            }
        },
        |s, target, left, right| {
            let coeff = coeffs[s];
            lift_row(target, left, right, |t, l, r| t + coeff * (l + r));
        },
    );
}

/// Grids narrower than this take the column pass in batches of columns
/// ([`column_batches`]) instead of lifting whole rows ([`lift_rows`]).
///
/// Lifting a whole row costs a fixed amount of bookkeeping per row and
/// step, which a short row does not pay back. Measured with `tools/perf` on
/// single-tile 9/7 and 5/3 images of about 2^22 samples, 32 to 256 samples
/// wide at 5 levels, whole rows retire more instructions than the batches
/// on 9/7 up to 96 samples wide (1% more at 96, 32% more at 32) and on 5/3
/// up to 32 (9% more), and 7% to 15% fewer from 128 up, though they are
/// already faster in wall time from 32 samples. 128 is the narrowest width
/// tried where whole rows are no worse on either measure for both filters.
const WHOLE_ROWS: usize = 128;

/// Columns per batch in [`column_batches`]. Eight `f32` or `i32` lanes fill
/// two 128-bit SSE2 vectors (or one AVX vector), and the compiler vectorizes
/// the per-lane loops by itself.
const LANES: usize = 8;

/// The column pass of a grid narrower than [`WHOLE_ROWS`]: the columns in
/// `columns`, in batches of [`LANES`] when there are at least `2 * LANES` of
/// them, then the rest one at a time. Each batch is gathered into a buffer
/// with one entry per row, lifted there by [`Synthesis::lift_lanes`], and
/// written back with its rows in image order.
///
/// Physical row `p` of the grid is image row `image_row(p)`: the grid may
/// hold its rows in block order, which the gather undoes, and the scatter
/// leaves every row in image order. The image's first row has the parity
/// `cas`.
///
/// The batch buffer, `LANES * height` samples, is at most half the grid,
/// and the single-column buffer, `height` samples, is allocated after it is
/// freed.
fn column_batches<S: Synthesis>(
    grid: &mut [S::Sample],
    width: usize,
    columns: Range<usize>,
    cas: usize,
    image_row: impl Fn(usize) -> usize,
) {
    let height = grid.len() / width;
    if height <= 1 {
        // One row is in image order already, and both kernels handle a
        // single sample there.
        S::inverse_rows(grid, width, columns, cas);
        return;
    }
    let count = columns.len();
    let full = if count >= 2 * LANES {
        count - count % LANES
    } else {
        0
    };
    if full > 0 {
        let mut buf = vec![[S::Sample::default(); LANES]; height];
        for x0 in (columns.start..columns.start + full).step_by(LANES) {
            column_batch::<S, LANES>(grid, width, x0, cas, &image_row, &mut buf);
        }
    }
    if full < count {
        let mut buf = vec![[S::Sample::default(); 1]; height];
        for x0 in columns.start + full..columns.end {
            column_batch::<S, 1>(grid, width, x0, cas, &image_row, &mut buf);
        }
    }
}

/// One batch of [`column_batches`]: the `L` columns from `x0`, gathered into
/// `buf` in image order, lifted, and written back in image order.
fn column_batch<S: Synthesis, const L: usize>(
    grid: &mut [S::Sample],
    width: usize,
    x0: usize,
    cas: usize,
    image_row: &impl Fn(usize) -> usize,
    buf: &mut [[S::Sample; L]],
) {
    for (p, src) in grid.chunks_exact(width).enumerate() {
        buf[image_row(p)].copy_from_slice(&src[x0..x0 + L]);
    }
    S::lift_lanes(buf, cas);
    for (dst, lanes) in grid.chunks_exact_mut(width).zip(buf.iter()) {
        dst[x0..x0 + L].copy_from_slice(lanes);
    }
}

/// One lifting sweep over every sample of the parity `start` selects, in all
/// `L` lanes: `s[i] = step(s[i], s[i - 1], s[i + 1])` lane by lane, in index
/// order. `signals` holds at least two samples.
///
/// The neighbors come from whole-sample symmetric (mirror) extension (ISO/IEC
/// 15444-1 F.3.6), as in [`lift_rows`]: at `i == 0` the left neighbor `-1`
/// mirrors to `1`, and at `i == n - 1` the right neighbor `n` mirrors to
/// `n - 2`. Every other sample reads its neighbors directly.
#[inline(always)]
fn lift<T: Copy, const L: usize>(
    signals: &mut [[T; L]],
    start: usize,
    step: impl Fn(T, T, T) -> T,
) {
    let n = signals.len();
    debug_assert!(n >= 2 && start <= 1);
    let apply = |target: &mut [T; L], left: &[T; L], right: &[T; L]| {
        for k in 0..L {
            target[k] = step(target[k], left[k], right[k]);
        }
    };
    let mut i = start;
    if i == 0 {
        let right = signals[1];
        apply(&mut signals[0], &right, &right);
        i = 2;
    }
    while i + 1 < n {
        let (left, right) = (signals[i - 1], signals[i + 1]);
        apply(&mut signals[i], &left, &right);
        i += 2;
    }
    if i == n - 1 {
        let left = signals[n - 2];
        apply(&mut signals[i], &left, &left);
    }
}

/// [`inverse_5_3_rows`] over `L` signals in lockstep, `signals[i][k]` being
/// sample `i` of signal `k`, at least two samples long: a sweep per step.
fn inverse_5_3_lanes<const L: usize>(signals: &mut [[i32; L]], cas: usize) {
    lift(signals, cas, update_5_3);
    lift(signals, 1 - cas, predict_5_3);
}

/// [`inverse_9_7_rows`] over `L` signals in lockstep, `signals[i][k]` being
/// sample `i` of signal `k`, at least two samples long: the scaling, then a
/// sweep per step.
fn inverse_9_7_lanes<const L: usize>(signals: &mut [[f32; L]], cas: usize) {
    let n = signals.len();
    let (low, high) = (cas, 1 - cas);
    let two_inv_k = 2.0 * (1.0 / K);
    for i in (low..n).step_by(2) {
        for v in &mut signals[i] {
            *v *= K;
        }
    }
    for i in (high..n).step_by(2) {
        for v in &mut signals[i] {
            *v *= two_inv_k;
        }
    }
    for (start, coeff) in [(low, -DELTA), (high, -GAMMA), (low, -BETA), (high, -ALPHA)] {
        lift(signals, start, |t, l, r| t + coeff * (l + r));
    }
}

/// One lifting sweep over one signal held split by index parity: `even`
/// holds samples `0, 2, 4, ...` and `odd` holds `1, 3, 5, ...`, so `even` has
/// as many as `odd` or one more, and together at least two. `parity` picks
/// the samples the sweep updates, `even` when 0 and `odd` when 1, and each
/// becomes `step(sample, left neighbor, right neighbor)`.
///
/// The neighbors of even sample `2i` are odd samples `i - 1` and `i`, and the
/// neighbors of odd sample `2i + 1` are even samples `i` and `i + 1`. The
/// mirror extension reaches past an end only at the first and last sample of
/// the whole signal, where both neighbors are the one sample inside it: the
/// first even sample reads `odd[0]` twice, and the last sample reads its one
/// neighbor twice. Every other sample reads its neighbors directly, from a
/// slice the sweep does not write, so the loop vectorizes.
#[inline(always)]
fn lift_split<T: Copy>(even: &mut [T], odd: &mut [T], parity: usize, step: impl Fn(T, T, T) -> T) {
    let (m, o) = (even.len(), odd.len());
    debug_assert!(o >= 1 && (m == o || m == o + 1));
    if parity == 0 {
        even[0] = step(even[0], odd[0], odd[0]);
        for ((t, &left), &right) in even[1..].iter_mut().zip(&*odd).zip(&odd[1..]) {
            *t = step(*t, left, right);
        }
        if m > o {
            even[m - 1] = step(even[m - 1], odd[o - 1], odd[o - 1]);
        }
    } else {
        for ((t, &left), &right) in odd.iter_mut().zip(&*even).zip(&even[1..]) {
            *t = step(*t, left, right);
        }
        if m == o {
            odd[o - 1] = step(odd[o - 1], even[m - 1], even[m - 1]);
        }
    }
}

/// [`inverse_5_3_rows`] over one signal held split by index parity, as in
/// [`lift_split`]. The arithmetic is the same, sample for sample.
fn inverse_5_3_split(even: &mut [i32], odd: &mut [i32], cas: usize) {
    if odd.is_empty() {
        // At most one sample, at index 0: halve it when it is high-pass.
        if cas == 1 {
            for v in even {
                *v /= 2;
            }
        }
        return;
    }
    lift_split(even, odd, cas, update_5_3);
    lift_split(even, odd, 1 - cas, predict_5_3);
}

/// [`inverse_9_7_rows`] over one signal held split by index parity, as in
/// [`lift_split`]. The arithmetic is the same, sample for sample.
fn inverse_9_7_split(even: &mut [f32], odd: &mut [f32], cas: usize) {
    if odd.is_empty() {
        return;
    }
    let two_inv_k = 2.0 * (1.0 / K);
    let (low, high) = if cas == 0 {
        (&mut *even, &mut *odd)
    } else {
        (&mut *odd, &mut *even)
    };
    for v in low.iter_mut() {
        *v *= K;
    }
    for v in high.iter_mut() {
        *v *= two_inv_k;
    }
    let (low, high) = (cas, 1 - cas);
    let lift = |even: &mut [f32], odd: &mut [f32], parity, coeff: f32| {
        lift_split(even, odd, parity, |t, left, right| {
            t + coeff * (left + right)
        });
    };
    lift(even, odd, low, -DELTA);
    lift(even, odd, high, -GAMMA);
    lift(even, odd, low, -BETA);
    lift(even, odd, high, -ALPHA);
}

/// The scalar kernels as they were before the edge-only extension and the
/// whole-row column pass, kept as the oracle for the kernels above: they look
/// up every neighbor through [`reflect`]. Also the scalar entry points the
/// 1-D tests call.
#[cfg(test)]
mod reference {
    use super::{ALPHA, BETA, DELTA, GAMMA, K};

    /// Whole-sample symmetric (mirror) extension (ISO/IEC 15444-1 F.3.6): map
    /// any index, including the negative and past-the-end ones the lifting
    /// steps reach for, onto a valid position in `0..n`, reflecting about the
    /// edge samples without repeating them. For `n > 1` the pattern has period
    /// `2 * (n - 1)`, so e.g. `-1 -> 1` and `n -> n - 2`.
    pub(super) fn reflect(i: isize, n: usize) -> usize {
        debug_assert!(n > 0);
        if n == 1 {
            return 0;
        }
        let period = 2 * (n as isize - 1);
        let mut k = i % period;
        if k < 0 {
            k += period;
        }
        if k >= n as isize {
            k = period - k;
        }
        k as usize
    }

    /// Inverse 5/3 over one signal, every neighbor through [`reflect`].
    pub(super) fn inverse_5_3(signal: &mut [i32], cas: usize) {
        let n = signal.len();
        if n <= 1 {
            if n == 1 && cas == 1 {
                signal[0] /= 2;
            }
            return;
        }
        let saturate = crate::mct::saturate;
        for i in (cas..n).step_by(2) {
            let left = signal[reflect(i as isize - 1, n)] as i64;
            let right = signal[reflect(i as isize + 1, n)] as i64;
            signal[i] = saturate(signal[i] as i64 - ((left + right + 2) >> 2));
        }
        for i in (1 - cas..n).step_by(2) {
            let left = signal[reflect(i as isize - 1, n)] as i64;
            let right = signal[reflect(i as isize + 1, n)] as i64;
            signal[i] = saturate(signal[i] as i64 + ((left + right) >> 1));
        }
    }

    /// Inverse 9/7 over one signal, every neighbor through [`reflect`].
    pub(super) fn inverse_9_7(signal: &mut [f32], cas: usize) {
        let n = signal.len();
        if n <= 1 {
            return;
        }
        let (low, high) = (cas, 1 - cas);
        let two_inv_k = 2.0 * (1.0 / K);
        for i in (low..n).step_by(2) {
            signal[i] *= K;
        }
        for i in (high..n).step_by(2) {
            signal[i] *= two_inv_k;
        }
        lift_step(signal, n, low, -DELTA);
        lift_step(signal, n, high, -GAMMA);
        lift_step(signal, n, low, -BETA);
        lift_step(signal, n, high, -ALPHA);
    }

    /// One 9/7 lifting sweep: add `coeff * (neighbor_left + neighbor_right)`
    /// to every sample of the parity `start` selects.
    pub(super) fn lift_step(signal: &mut [f32], n: usize, start: usize, coeff: f32) {
        for i in (start..n).step_by(2) {
            let left = signal[reflect(i as isize - 1, n)];
            let right = signal[reflect(i as isize + 1, n)];
            signal[i] += coeff * (left + right);
        }
    }

    /// [`super::inverse_5_3_rows`] on one signal: the shipped column kernel
    /// on a grid one sample wide.
    pub(super) fn lane_5_3(signal: &mut [i32], cas: usize) {
        super::inverse_5_3_rows(signal, 1, 0..1, cas);
    }

    /// [`super::inverse_9_7_rows`] on one signal: the shipped column kernel
    /// on a grid one sample wide.
    pub(super) fn lane_9_7(signal: &mut [f32], cas: usize) {
        super::inverse_9_7_rows(signal, 1, 0..1, cas);
    }
}

/// The edge-only kernels against the [`reflect`](reference::reflect) ones,
/// bit for bit, on every length from 0 to 40 (so `n = 1, 2, 3` and both
/// parities of the last sample) and both parities of the first sample. The
/// column kernels run on grids one and several columns wide, with a different
/// signal in each column, over all the columns and over a range of them.
#[cfg(test)]
mod edge_extension {
    use super::{
        interleave, inverse_5_3_rows, inverse_5_3_split, inverse_9_7_rows, inverse_9_7_split,
        reference,
    };
    use std::ops::Range;

    /// A fixed, column- and index-dependent sample pattern with large swings,
    /// so a wrong neighbor changes the result.
    fn sample(i: usize, lane: usize, n: usize) -> i64 {
        let h = (i as u64 + 1)
            .wrapping_mul(0x9e37_79b9_7f4a_7c15)
            .wrapping_add((lane as u64 + 1).wrapping_mul(0xbf58_476d_1ce4_e5b9))
            .wrapping_add(n as u64);
        ((h >> 33) % 20_001) as i64 - 10_000
    }

    /// A column kernel and what checks it: how a sample of [`sample`] is
    /// made, the [`reflect`](reference::reflect) kernel, and the bits to
    /// compare.
    struct Filter<T> {
        make: fn(i64) -> T,
        kernel: fn(&mut [T], usize, Range<usize>, usize),
        reference: fn(&mut [T], usize),
        bits: fn(T) -> u32,
    }

    const F53: Filter<i32> = Filter {
        make: |v| v as i32,
        kernel: inverse_5_3_rows,
        reference: reference::inverse_5_3,
        bits: |v| v as u32,
    };

    const F97: Filter<f32> = Filter {
        make: |v| v as f32 / 7.0,
        kernel: inverse_9_7_rows,
        reference: reference::inverse_9_7,
        bits: f32::to_bits,
    };

    /// Run the filter's kernel over `columns` of an `n`-row grid `width`
    /// wide, and check each column against the reference kernel (inside
    /// `columns`) or untouched (outside), bit for bit.
    fn check<T: Copy>(f: &Filter<T>, n: usize, cas: usize, width: usize, columns: Range<usize>) {
        let mut grid: Vec<T> = (0..n * width)
            .map(|at| (f.make)(sample(at / width, at % width, n)))
            .collect();
        let before = grid.clone();
        (f.kernel)(&mut grid, width, columns.clone(), cas);
        for k in 0..width {
            let mut want: Vec<T> = before.iter().skip(k).step_by(width).copied().collect();
            if columns.contains(&k) {
                (f.reference)(&mut want, cas);
            }
            let got: Vec<u32> = grid
                .iter()
                .skip(k)
                .step_by(width)
                .map(|&v| (f.bits)(v))
                .collect();
            let want: Vec<u32> = want.into_iter().map(f.bits).collect();
            assert_eq!(
                got, want,
                "n {n} cas {cas} width {width} columns {columns:?} column {k}"
            );
        }
    }

    /// Both filters on one length and first parity: one column, nine
    /// columns, and columns 2 to 7 of nine.
    fn check_all(n: usize, cas: usize) {
        for (width, columns) in [(1, 0..1), (9, 0..9), (9, 2..7)] {
            check(&F53, n, cas, width, columns.clone());
            check(&F97, n, cas, width, columns);
        }
    }

    /// The batch kernels, [`Synthesis::lift_lanes`](super::Synthesis::lift_lanes),
    /// at one and at eight lanes against the [`reflect`](reference::reflect)
    /// ones, on every length from 2 to 40 and both first parities.
    #[test]
    fn lane_kernels_match_reflect() {
        use super::{Irreversible97, LANES, Reversible53, Synthesis};
        fn run<S: Synthesis, const L: usize>(
            make: fn(i64) -> S::Sample,
            reference: fn(&mut [S::Sample], usize),
            bits: fn(S::Sample) -> u32,
        ) {
            for n in 2..=40 {
                for cas in [0, 1] {
                    let mut signals: Vec<[S::Sample; L]> = (0..n)
                        .map(|i| std::array::from_fn(|k| make(sample(i, k, n))))
                        .collect();
                    let before: Vec<S::Sample> = signals.as_flattened().to_vec();
                    S::lift_lanes::<L>(&mut signals, cas);
                    let grid = signals.as_flattened();
                    for k in 0..L {
                        let mut want: Vec<S::Sample> =
                            before.iter().skip(k).step_by(L).copied().collect();
                        reference(&mut want, cas);
                        let got: Vec<u32> =
                            grid.iter().skip(k).step_by(L).map(|&v| bits(v)).collect();
                        let want: Vec<u32> = want.into_iter().map(bits).collect();
                        assert_eq!(got, want, "n {n} cas {cas} lanes {L} lane {k}");
                    }
                }
            }
        }
        run::<Reversible53, 1>(F53.make, F53.reference, F53.bits);
        run::<Reversible53, LANES>(F53.make, F53.reference, F53.bits);
        run::<Irreversible97, 1>(F97.make, F97.reference, F97.bits);
        run::<Irreversible97, LANES>(F97.make, F97.reference, F97.bits);
    }

    /// The shortest signals, where the two ends are one or two samples apart
    /// and the first sample's left neighbor and the last sample's right
    /// neighbor can be the same sample.
    #[test]
    fn short_signals_match_reflect() {
        for n in 0..=3 {
            for cas in [0, 1] {
                check_all(n, cas);
            }
        }
    }

    #[test]
    fn every_length_to_40_matches_reflect() {
        for n in 4..=40 {
            for cas in [0, 1] {
                check_all(n, cas);
            }
        }
    }

    /// Split `x` by index parity, run `kernel` on the two halves, and
    /// interleave them back.
    fn split_run<T: Copy + Default>(
        x: &[T],
        cas: usize,
        kernel: fn(&mut [T], &mut [T], usize),
    ) -> Vec<T> {
        let mut even: Vec<T> = x.iter().step_by(2).copied().collect();
        let mut odd: Vec<T> = x.iter().skip(1).step_by(2).copied().collect();
        kernel(&mut even, &mut odd, cas);
        let mut out = vec![T::default(); x.len()];
        interleave(&mut out, &even, &odd);
        out
    }

    /// The split row kernels against the [`reflect`](reference::reflect)
    /// ones, bit for bit, on every length from 0 to 40 and both parities of
    /// the first sample: the one-sample cases, `n = 2` where the first and
    /// last sample read the same neighbor, and both parities of the last
    /// sample.
    #[test]
    fn split_kernels_match_reflect() {
        for n in 0..=40 {
            for cas in [0, 1] {
                let x: Vec<i32> = (0..n).map(|i| sample(i, 0, n) as i32).collect();
                let mut want = x.clone();
                reference::inverse_5_3(&mut want, cas);
                let got = split_run(&x, cas, inverse_5_3_split);
                assert_eq!(got, want, "5/3 n {n} cas {cas}");

                let x: Vec<f32> = (0..n).map(|i| sample(i, 1, n) as f32 / 7.0).collect();
                let mut want = x.clone();
                reference::inverse_9_7(&mut want, cas);
                let got = split_run(&x, cas, inverse_9_7_split);
                let bits = |v: &[f32]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
                assert_eq!(bits(&got), bits(&want), "9/7 n {n} cas {cas}");
            }
        }
    }

    /// Hand-checked 5/3 vectors at `n = 2` and `n = 3`, independent of
    /// [`reference::reflect`]. With `cas = 0` and `[s0, d0]`: `s0 -= (2*d0 +
    /// 2) >> 2`, then `d0 += (2*s0) >> 1`. With `cas = 1` and `[d0, s0, d1]`:
    /// `s0 -= (d0 + d1 + 2) >> 2`, then `d0 += (2*s0) >> 1` and `d1 += (2*s0)
    /// >> 1`.
    #[test]
    fn short_5_3_vectors() {
        let lane_5_3 = reference::lane_5_3;
        let mut a = [10, 4];
        lane_5_3(&mut a, 0);
        // s0 = 10 - (8 + 2) >> 2 = 8; d0 = 4 + 16 >> 1 = 12.
        assert_eq!(a, [8, 12]);
        let mut a = [4, 10];
        lane_5_3(&mut a, 1);
        // Low-pass at index 1: s0 = 10 - (8 + 2) >> 2 = 8; d0 = 4 + 8 = 12.
        assert_eq!(a, [12, 8]);
        let mut a = [3, 20, -5];
        lane_5_3(&mut a, 1);
        // s0 = 20 - (3 - 5 + 2) >> 2 = 20; d0 = 3 + 20 = 23; d1 = -5 + 20 = 15.
        assert_eq!(a, [23, 20, 15]);
        let mut a = [20, 3, 12];
        lane_5_3(&mut a, 0);
        // s0 = 20 - (6 + 2) >> 2 = 18; s1 = 12 - (6 + 2) >> 2 = 10;
        // d0 = 3 + (18 + 10) >> 1 = 17.
        assert_eq!(a, [18, 17, 10]);
    }
}

#[cfg(test)]
mod tests {
    use super::reference::{lane_5_3, lane_9_7, lift_step, reflect};
    use super::{
        ALPHA, BETA, Band, Bands, DELTA, DetailBands, GAMMA, Irreversible97, K, Reversible53,
        reconstruct,
    };

    fn band<T>(origin: (u32, u32), width: usize, height: usize, data: Vec<T>) -> Band<T> {
        Band {
            origin,
            width,
            height,
            data,
        }
    }

    /// A level whose detail bands are all empty passes its one low-pass
    /// sample through, and a level with no sample stays empty, on both
    /// filters.
    #[test]
    fn a_level_of_empty_detail_bands_passes_through() {
        // The sample sits at (2, 4) of the finer level, so the coarser LL is at (1, 2).
        let bands = Bands {
            ll: band((1, 2), 1, 1, vec![-7i32]),
            levels: vec![DetailBands {
                hl: band((1, 2), 0, 1, vec![]),
                lh: band((1, 2), 1, 0, vec![]),
                hh: band((1, 2), 0, 0, vec![]),
            }],
        };
        let out = reconstruct::<Reversible53>(bands);
        assert_eq!(
            (out.origin, out.width, out.height, out.data),
            ((2, 4), 1, 1, vec![-7])
        );
        let bands = Bands {
            ll: band((1, 2), 1, 1, vec![-7.5f32]),
            levels: vec![DetailBands {
                hl: band((1, 2), 0, 1, vec![]),
                lh: band((1, 2), 1, 0, vec![]),
                hh: band((1, 2), 0, 0, vec![]),
            }],
        };
        let out = reconstruct::<Irreversible97>(bands);
        assert_eq!(out.data, vec![-7.5]);

        // No low-pass sample and no detail one: an empty level at an odd
        // origin, which lifts nothing.
        let bands = Bands {
            ll: band((1, 1), 0, 0, Vec::<i32>::new()),
            levels: vec![DetailBands {
                hl: band((0, 1), 0, 0, vec![]),
                lh: band((1, 0), 0, 0, vec![]),
                hh: band((0, 0), 0, 0, vec![]),
            }],
        };
        let out = reconstruct::<Reversible53>(bands);
        assert_eq!(
            (out.origin, out.width, out.height, out.data.len()),
            ((1, 1), 0, 0, 0)
        );
    }

    /// Forward 5/3 lifting, the exact inverse of
    /// [`inverse_5_3_rows`](super::inverse_5_3_rows), transcribed straight
    /// from the standard's predict-then-update order. Kept in the test module
    /// so the round-trip checks the inverse against an independent
    /// implementation of the forward transform rather than against itself.
    fn forward_5_3(signal: &mut [i32], cas: usize) {
        let n = signal.len();
        if n <= 1 {
            if n == 1 && cas == 1 {
                signal[0] *= 2;
            }
            return;
        }
        for i in (1 - cas..n).step_by(2) {
            let left = signal[reflect(i as isize - 1, n)];
            let right = signal[reflect(i as isize + 1, n)];
            signal[i] -= (left + right) >> 1;
        }
        for i in (cas..n).step_by(2) {
            let left = signal[reflect(i as isize - 1, n)];
            let right = signal[reflect(i as isize + 1, n)];
            signal[i] += (left + right + 2) >> 2;
        }
    }

    /// Forward 9/7 lifting, the exact inverse of
    /// [`inverse_9_7_rows`](super::inverse_9_7_rows): the lifting
    /// pairs in forward order then the reciprocal scaling.
    fn forward_9_7(signal: &mut [f32], cas: usize) {
        let n = signal.len();
        if n <= 1 {
            return;
        }
        let (low, high) = (cas, 1 - cas);
        lift_step(signal, n, high, ALPHA);
        lift_step(signal, n, low, BETA);
        lift_step(signal, n, high, GAMMA);
        lift_step(signal, n, low, DELTA);
        // Reciprocals of the inverse scaling: low-pass by 1/K, high-pass by K/2
        // (the inverse multiplies high-pass by 2/K, carrying the subband gain).
        for i in (low..n).step_by(2) {
            signal[i] *= 1.0 / K;
        }
        for i in (high..n).step_by(2) {
            signal[i] *= K / 2.0;
        }
    }

    /// Each 9/7 constant is the nearest `f32` to its decimal value in ISO/IEC
    /// 15444-1 Table F.4. Rounding the `f64` to `f32` is a correct nearest
    /// rounding here: no value lies near enough to an `f32` midpoint for the
    /// double rounding to matter.
    #[test]
    fn constants_are_the_nearest_f32_to_table_f4() {
        assert_eq!(ALPHA, -1.586_134_342_059_924_f64 as f32);
        assert_eq!(BETA, -0.052_980_118_572_961_f64 as f32);
        assert_eq!(GAMMA, 0.882_911_075_530_934_f64 as f32);
        assert_eq!(DELTA, 0.443_506_852_043_971_f64 as f32);
        assert_eq!(K, 1.230_174_104_914_001_f64 as f32);
    }

    /// Whole-sample symmetric extension reflects about the edges without
    /// repeating them: `-1 -> 1`, `n -> n - 2`, period `2(n-1)`.
    #[test]
    fn reflect_mirrors_about_edges() {
        // n = 4, period 6.
        assert_eq!(reflect(-1, 4), 1);
        assert_eq!(reflect(-2, 4), 2);
        assert_eq!(reflect(4, 4), 2);
        assert_eq!(reflect(5, 4), 1);
        assert_eq!(reflect(6, 4), 0);
        // In-range indices are returned unchanged.
        for i in 0..4 {
            assert_eq!(reflect(i as isize, 4), i);
        }
        // Degenerate single sample: everything folds to 0.
        for i in -3..3 {
            assert_eq!(reflect(i, 1), 0);
        }
    }

    /// A non-first tile-component under a high `NL` over a tiny tile can have its
    /// coarse resolutions empty at an odd origin, so a coefficient is high-pass a
    /// different number of times than its nominal subband gain. With the gain
    /// carried per high-pass filtering (2/K) rather than baked into the step
    /// (2^gain), the 9/7 reconstruction is correct here; the old form was not
    /// (#126). These are `p1_06`'s tile (1,0), component 0 — `x ∈ [3, 6)`,
    /// `NL = 4` — with its dequantized coefficients (LL empty; the DC is carried
    /// by an HL coefficient at the first non-empty level), and the expected
    /// column-constant output matches the ISO/IEC 15444-4 reference within class.
    #[test]
    fn empty_coarse_resolution_carries_the_subband_gain_per_filter() {
        fn fb(ox: u32, oy: u32, w: usize, h: usize, data: &[f32]) -> Band<f32> {
            Band {
                origin: (ox, oy),
                width: w,
                height: h,
                data: data.to_vec(),
            }
        }
        let bands = Bands {
            ll: fb(1, 0, 0, 1, &[]),
            levels: vec![
                DetailBands {
                    hl: fb(0, 0, 0, 1, &[]),
                    lh: fb(1, 0, 0, 0, &[]),
                    hh: fb(0, 0, 0, 0, &[]),
                },
                // First non-empty level: a lone HL coefficient carries the DC.
                DetailBands {
                    hl: fb(0, 0, 1, 1, &[4.910_476]),
                    lh: fb(1, 0, 0, 0, &[]),
                    hh: fb(0, 0, 1, 0, &[]),
                },
                DetailBands {
                    hl: fb(1, 0, 0, 1, &[]),
                    lh: fb(1, 0, 1, 1, &[0.0]),
                    hh: fb(1, 0, 0, 1, &[]),
                },
                DetailBands {
                    hl: fb(
                        1,
                        0,
                        2,
                        2,
                        &[-21.382_141, 2.101_135, -21.382_141, 2.101_135],
                    ),
                    lh: fb(2, 0, 1, 1, &[0.0]),
                    hh: fb(1, 0, 2, 1, &[0.0, 0.0]),
                },
            ],
        };
        let out = reconstruct::<Irreversible97>(bands);
        assert_eq!((out.width, out.height), (3, 3));
        // Column-constant (all vertical detail is zero), the reference structure.
        let expected = [-23.819, 14.551, 14.359];
        for (i, v) in out.data.iter().enumerate() {
            let want = expected[i % 3];
            assert!(
                (v - want).abs() < 0.02,
                "sample {i}: got {v}, want ~{want} (gain must be per-filter, not 2^gain)"
            );
        }
    }

    /// A worked 5/3 vector derived by hand from F.3.8.2, independent of the
    /// forward reference: the interleaved subband array `[10, 0, 33, 10]` (the
    /// forward 5/3 of the ramp `[10, 20, 30, 40]`) inverts back to the ramp.
    #[test]
    fn inverse_5_3_known_vector() {
        let mut a = [10, 0, 33, 10];
        lane_5_3(&mut a, 0);
        assert_eq!(a, [10, 20, 30, 40]);
    }

    /// 5/3 is the lossless path, so forward-then-inverse must be bit-exact for
    /// every length, including the odd lengths and tiny boundary cases.
    #[test]
    fn inverse_5_3_round_trips_bit_exact() {
        let signals: &[&[i32]] = &[
            &[],
            &[42],
            &[7, -7],
            &[1, 2, 3],
            &[10, 20, 30, 40],
            &[5, -3, 0, 9, -100, 64, 7],
            &[0, 0, 0, 0, 0, 0, 0, 0],
            &[-5, -10, -15, -20, -25, -30],
            &[1000, -1000, 500, -500, 250, -250, 125, -125, 1],
        ];
        for &s in signals {
            for cas in [0, 1] {
                let mut a = s.to_vec();
                forward_5_3(&mut a, cas);
                lane_5_3(&mut a, cas);
                assert_eq!(
                    a,
                    s,
                    "5/3 round-trip mismatch for len {} cas {cas}",
                    s.len()
                );
            }
        }
    }

    /// Hostile coefficients at the Tier-1 magnitude ceiling (~2^30 after
    /// double-scale halving) must saturate, not overflow: the raw lifting sums
    /// leave `i32`, which would panic any overflow-checked build.
    #[test]
    fn inverse_5_3_saturates_on_extreme_coefficients() {
        for cas in [0, 1] {
            let mut a = [i32::MAX / 2, i32::MIN / 2, i32::MAX / 2, i32::MIN / 2];
            lane_5_3(&mut a, cas); // must not panic
            let mut b = [i32::MAX, i32::MIN, i32::MAX, i32::MIN, i32::MAX];
            lane_5_3(&mut b, cas); // must not panic
        }
    }

    /// 9/7 is float, so forward-then-inverse must recover the input within a
    /// tight tolerance across odd, even, and boundary lengths.
    #[test]
    fn inverse_9_7_round_trips_within_tolerance() {
        let lengths = [2usize, 3, 4, 5, 6, 7, 8, 9, 16, 31];
        for &len in &lengths {
            // A deterministic mix of a ramp and an alternating component.
            let original: Vec<f32> = (0..len)
                .map(|i| i as f32 * 1.5 - if i.is_multiple_of(2) { 3.0 } else { -2.0 })
                .collect();
            for cas in [0, 1] {
                let mut a = original.clone();
                forward_9_7(&mut a, cas);
                lane_9_7(&mut a, cas);
                for (got, want) in a.iter().zip(&original) {
                    assert!(
                        (got - want).abs() < 1e-3,
                        "9/7 round-trip mismatch at len {len} cas {cas}: got {got}, want {want}",
                    );
                }
            }
        }
    }

    /// A constant (DC) signal is the canonical low-pass case: the forward
    /// transform leaves all energy in the low band (the high-pass coefficients
    /// vanish), and the inverse reconstructs the constant. A structural check on
    /// the lifting, separate from the round-trip. (The *absolute* 9/7 scaling
    /// convention is sealed against the OpenJPEG oracle at integration, P1.7;
    /// a self-contained synthetic test cannot pin it.)
    #[test]
    fn inverse_9_7_preserves_dc() {
        let len = 8;
        let mut a = vec![5.0f32; len];
        forward_9_7(&mut a, 0);
        // High-pass (odd) coefficients of a constant signal vanish.
        for i in (1..len).step_by(2) {
            assert!(a[i].abs() < 1e-3, "high-pass coeff {i} = {}", a[i]);
        }
        lane_9_7(&mut a, 0);
        for &v in &a {
            assert!((v - 5.0).abs() < 1e-3, "DC not preserved: {v}");
        }
    }

    /// Both kernels must handle empty and single-sample slices as identity
    /// without panicking (no high-pass partner to undo).
    #[test]
    fn degenerate_lengths_are_identity() {
        for cas in [0, 1] {
            let mut empty_i: [i32; 0] = [];
            lane_5_3(&mut empty_i, cas);
            let mut empty_f: [f32; 0] = [];
            lane_9_7(&mut empty_f, cas);
            // A single sample passes through 9/7 whichever band it is in.
            let mut one_f = [42.0f32];
            lane_9_7(&mut one_f, cas);
            assert_eq!(one_f, [42.0]);
        }
        // 5/3 passes a lone low-pass sample through and halves a lone high-pass
        // one (`tiledp[0] /= 2` in `opj_idwt53_h`), truncating toward zero.
        let mut one_low = [42];
        lane_5_3(&mut one_low, 0);
        assert_eq!(one_low, [42]);
        let mut one_high = [42];
        lane_5_3(&mut one_high, 1);
        assert_eq!(one_high, [21]);
        let mut one_high_negative = [-43];
        lane_5_3(&mut one_high_negative, 1);
        assert_eq!(one_high_negative, [-21], "truncating division, not a floor");
    }

    // ---- 2-D multi-level driver ----------------------------------------------
    //
    // Same philosophy as the 1-D round-trips above: an independent forward 2-D
    // transform (rows then columns, then deinterleave into the four subbands)
    // builds the coefficient pyramid that `inverse` must take back to the image.

    use super::{Samples, inverse};
    use crate::codestream::MainHeader;
    use crate::codestream::markers::{Qcd, QuantStyle, Transform};
    use crate::pipeline::SubbandCoeffs;

    /// A minimal single-component main header. The inverse reads only the
    /// transform choice and the decomposition-level count from it (both checked
    /// against the pyramid in debug builds); the rest is filler.
    fn header(transform: Transform, levels: u8, w: u32, h: u32) -> MainHeader {
        let qcd = Qcd {
            style: QuantStyle::None,
            guard_bits: 2,
            steps: Vec::new(),
        };
        MainHeader::single_component((w, h), (16, false), (levels, transform), qcd)
    }

    /// Forward 1-D kernel down every column then across every row, in place —
    /// the analysis counterpart of [`super::merge_level`]'s rows-then-columns
    /// synthesis (the passes must run in the reverse order to round-trip).
    /// `cas_x`/`cas_y` are the parities of the grid's own first coordinates.
    fn forward_2d<T: Copy + Default, F: Fn(&mut [T], usize)>(
        grid: &mut [T],
        w: usize,
        h: usize,
        cas_x: usize,
        cas_y: usize,
        fwd: &F,
    ) {
        let mut col = vec![T::default(); h];
        for x in 0..w {
            for (y, slot) in col.iter_mut().enumerate() {
                *slot = grid[y * w + x];
            }
            fwd(&mut col, cas_y);
            for (y, &v) in col.iter().enumerate() {
                grid[y * w + x] = v;
            }
        }
        if w > 0 {
            for row in grid.chunks_exact_mut(w) {
                fwd(row, cas_x);
            }
        }
    }

    /// Deinterleave one `(col_off, row_off)` parity quadrant of a transformed
    /// grid into a subband sitting at `origin` on the tile-component grid.
    fn gather<T: Copy + Default>(
        grid: &[T],
        w: usize,
        h: usize,
        col_off: usize,
        row_off: usize,
        origin: (u32, u32),
    ) -> Band<T> {
        let bw = (w - col_off.min(w)).div_ceil(2);
        let bh = (h - row_off.min(h)).div_ceil(2);
        let mut data = vec![T::default(); bw * bh];
        for by in 0..bh {
            for bx in 0..bw {
                data[by * bw + bx] = grid[(2 * by + row_off) * w + (2 * bx + col_off)];
            }
        }
        Band {
            origin,
            width: bw,
            height: bh,
            data,
        }
    }

    /// Build the coefficient pyramid for `levels` decompositions of a
    /// tile-component whose top-left sample sits at `(u0, v0)`: forward-transform
    /// at that level's parity, split off the three detail bands at the origins
    /// ISO Eq. B-15 gives them, recurse on the LL. Stores the detail levels
    /// coarsest-first, the order [`inverse`] consumes.
    ///
    /// This is the analysis side of the whole 2-D driver, origin and all: a tile
    /// away from the canvas origin decomposes on odd parities, and a pyramid
    /// built here at an odd origin is exactly what a real encoder would emit for
    /// that tile.
    fn forward_bands_at<T: Copy + Default, F: Fn(&mut [T], usize)>(
        image: &[T],
        w: usize,
        h: usize,
        levels: usize,
        fwd: &F,
        u0: u32,
        v0: u32,
    ) -> Bands<T> {
        let mut data = image.to_vec();
        let (mut cw, mut ch) = (w, h);
        let (mut u, mut v) = (u0, v0);
        let mut details = Vec::new();
        for _ in 0..levels {
            let (cas_x, cas_y) = ((u & 1) as usize, (v & 1) as usize);
            forward_2d(&mut data, cw, ch, cas_x, cas_y, fwd);
            // Eq. B-15: the low-pass band starts at ceil(u/2), the high-pass at
            // floor(u/2) — which is why the two sum back to u in `merge_level`.
            let (lo_x, hi_x) = (u.div_ceil(2), u / 2);
            let (lo_y, hi_y) = (v.div_ceil(2), v / 2);
            let ll = gather(&data, cw, ch, cas_x, cas_y, (lo_x, lo_y));
            let hl = gather(&data, cw, ch, 1 - cas_x, cas_y, (hi_x, lo_y));
            let lh = gather(&data, cw, ch, cas_x, 1 - cas_y, (lo_x, hi_y));
            let hh = gather(&data, cw, ch, 1 - cas_x, 1 - cas_y, (hi_x, hi_y));
            details.push(DetailBands { hl, lh, hh });
            cw = ll.width;
            ch = ll.height;
            (u, v) = (lo_x, lo_y);
            data = ll.data;
        }
        details.reverse();
        Bands {
            ll: Band {
                origin: (u, v),
                width: cw,
                height: ch,
                data,
            },
            levels: details,
        }
    }

    /// [`forward_bands_at`] for a tile-component at the canvas origin.
    fn forward_bands<T: Copy + Default, F: Fn(&mut [T], usize)>(
        image: &[T],
        w: usize,
        h: usize,
        levels: usize,
        fwd: &F,
    ) -> Bands<T> {
        forward_bands_at(image, w, h, levels, fwd, 0, 0)
    }

    /// A small deterministic, non-separable image of the given dimensions.
    fn ramp(w: usize, h: usize) -> Vec<i32> {
        (0..w * h).map(|i| (i as i32 * 7 % 23) - 11).collect()
    }

    /// (width, height, levels): odd and even extents, 0..=3 levels, and the
    /// degenerate single-row / single-column shapes.
    const CASES: [(usize, usize, usize); 10] = [
        (1, 1, 0),
        (6, 4, 0),
        (4, 4, 1),
        (5, 3, 1),
        (9, 1, 1),
        (4, 4, 2),
        (7, 5, 2),
        (3, 9, 2),
        (8, 8, 3),
        (1, 8, 3),
    ];

    /// 5/3 is the lossless path: the full pyramid must reconstruct bit-exactly,
    /// including the zero-level (identity) and single-axis cases.
    #[test]
    fn reconstruct_5_3_bit_exact() {
        for (w, h, levels) in CASES {
            let image = ramp(w, h);
            let bands = forward_bands(&image, w, h, levels, &forward_5_3);
            let hdr = header(Transform::Reversible53, levels as u8, w as u32, h as u32);
            let out = inverse(&hdr, 0, SubbandCoeffs::Reversible(bands)).unwrap();
            assert_eq!(
                out,
                Samples::Reversible(image),
                "5/3 mismatch for {w}x{h}, {levels} levels"
            );
        }
    }

    /// The same pyramid built for a tile-component that does *not* start at the
    /// canvas origin. An odd origin flips the interleave parity of that level —
    /// the low-pass band lands on the odd columns, and index 0 of an interleaved
    /// row is a high-pass sample — which is the case a single tile at the origin
    /// never produces. 5/3 is lossless, so it must still reconstruct bit-exactly.
    ///
    /// The origins keep flipping parity as the pyramid coarsens: 1 and 3 are odd
    /// at the finest level, 2 is even there but odd one level up
    /// (`ceil(2/2) == 1`), and 6 stays even for two levels before turning odd.
    #[test]
    fn reconstruct_5_3_bit_exact_at_odd_origins() {
        for (w, h, levels) in CASES {
            for (u0, v0) in ODD_ORIGINS {
                let image = ramp(w, h);
                let bands = forward_bands_at(&image, w, h, levels, &forward_5_3, u0, v0);
                let hdr = header(Transform::Reversible53, levels as u8, w as u32, h as u32);
                let out = inverse(&hdr, 0, SubbandCoeffs::Reversible(bands)).unwrap();
                assert_eq!(
                    out,
                    Samples::Reversible(image),
                    "5/3 mismatch for {w}x{h}, {levels} levels at origin ({u0}, {v0})"
                );
            }
        }
    }

    /// [`reconstruct_5_3_bit_exact_at_odd_origins`] for the irreversible path:
    /// the 9/7 lifting swaps which parity each of its four steps sweeps, and an
    /// off-by-one there surfaces as reconstruction error, not as a panic.
    #[test]
    fn reconstruct_9_7_within_tolerance_at_odd_origins() {
        for (w, h, levels) in CASES {
            for (u0, v0) in ODD_ORIGINS {
                let image = ramp(w, h);
                let as_f32: Vec<f32> = image.iter().map(|&v| v as f32).collect();
                let bands = forward_bands_at(&as_f32, w, h, levels, &forward_9_7, u0, v0);
                let hdr = header(Transform::Irreversible97, levels as u8, w as u32, h as u32);
                let out = inverse(&hdr, 0, SubbandCoeffs::Irreversible(bands)).unwrap();

                let Samples::Irreversible(values) = out else {
                    panic!("the 9/7 path must carry f32");
                };
                let rounded: Vec<i32> = values.iter().map(|v| v.round_ties_even() as i32).collect();
                assert_eq!(
                    rounded, image,
                    "9/7 mismatch for {w}x{h}, {levels} levels at origin ({u0}, {v0})"
                );
            }
        }
    }

    /// Tile-component origins that flip the interleave parity somewhere in the
    /// pyramid, on one axis or both.
    const ODD_ORIGINS: [(u32, u32); 6] = [(1, 0), (0, 1), (1, 1), (3, 2), (2, 6), (5, 7)];

    /// The band origins a level is built from must add back to that resolution's
    /// own origin — `ceil(u0/2) + floor(u0/2) == u0` — the identity
    /// [`super::merge_level`] recovers the interleave parity from. Pinned here so
    /// a change to the subband geometry cannot quietly cut the DWT's only link to
    /// the tile's coordinate frame.
    #[test]
    fn band_origins_sum_back_to_the_resolution_origin() {
        for (u0, v0) in [(0u32, 0u32), (1, 1), (2, 3), (7, 6), (255, 256)] {
            let image = ramp(8, 8);
            let bands = forward_bands_at(&image, 8, 8, 1, &forward_5_3, u0, v0);
            let level = &bands.levels[0];
            assert_eq!(bands.ll.origin.0 + level.hl.origin.0, u0);
            assert_eq!(bands.ll.origin.1 + level.lh.origin.1, v0);
        }
    }

    /// 9/7 is float and stays float: `inverse` no longer rounds, so the samples
    /// reach `image::assemble` unrounded. Rounding an integer-valued image
    /// through the round-trip still recovers it exactly (the per-sample error
    /// stays far below 0.5).
    #[test]
    fn reconstruct_9_7_within_tolerance() {
        for (w, h, levels) in CASES {
            let image = ramp(w, h);
            let as_f32: Vec<f32> = image.iter().map(|&v| v as f32).collect();
            let bands = forward_bands(&as_f32, w, h, levels, &forward_9_7);
            let hdr = header(Transform::Irreversible97, levels as u8, w as u32, h as u32);
            let out = inverse(&hdr, 0, SubbandCoeffs::Irreversible(bands)).unwrap();

            let Samples::Irreversible(values) = out else {
                panic!("the 9/7 path must carry f32");
            };
            let rounded: Vec<i32> = values.iter().map(|v| v.round_ties_even() as i32).collect();
            assert_eq!(rounded, image, "9/7 mismatch for {w}x{h}, {levels} levels");
        }
    }

    /// The irreversible path hands `assemble` unrounded samples. A decoder that
    /// rounded here would destroy the precision the inverse color transform
    /// needs (issue #76).
    #[test]
    fn the_irreversible_path_is_not_rounded_by_the_dwt() {
        // A single 1x1 LL band with no decomposition: `inverse` returns it as is.
        let hdr = header(Transform::Irreversible97, 0, 1, 1);
        let bands = Bands {
            ll: Band {
                origin: (0, 0),
                width: 1,
                height: 1,
                data: vec![2.5f32],
            },
            levels: Vec::new(),
        };
        let out = inverse(&hdr, 0, SubbandCoeffs::Irreversible(bands)).unwrap();
        assert_eq!(out, Samples::Irreversible(vec![2.5]));
    }
}

/// The block-layout merge against the interleaved scatter it replaced, kept
/// here as the oracle: random pyramids at random origins, with empty bands and
/// one-sample levels among them, must reconstruct bit for bit the same on both
/// filters.
#[cfg(test)]
mod scatter_differential {
    use super::reference::{inverse_5_3, inverse_9_7};
    use super::{Band, Bands, DetailBands, Irreversible97, Reversible53, reconstruct};

    /// Place `band` at the interleaved position `(2*by + row_off, 2*bx + col_off)`.
    fn scatter<T: Copy>(
        grid: &mut [T],
        width: usize,
        band: &Band<T>,
        col_off: usize,
        row_off: usize,
    ) {
        for by in 0..band.height {
            for bx in 0..band.width {
                grid[(2 * by + row_off) * width + 2 * bx + col_off] =
                    band.data[by * band.width + bx];
            }
        }
    }

    /// The merge as it was: scatter the four bands into the interleaved grid,
    /// then run the kernel across the rows and down the columns in place.
    fn merge<T: Copy + Default, F: Fn(&mut [T], usize)>(
        ll: &Band<T>,
        detail: &DetailBands<T>,
        kernel: &F,
    ) -> Band<T> {
        let (hl, lh, hh) = (&detail.hl, &detail.lh, &detail.hh);
        let (u0, v0) = (ll.origin.0 + hl.origin.0, ll.origin.1 + lh.origin.1);
        let (cas_x, cas_y) = ((u0 & 1) as usize, (v0 & 1) as usize);
        let width = ll.width + hl.width;
        let height = ll.height + lh.height;
        let mut grid = vec![T::default(); width * height];
        scatter(&mut grid, width, ll, cas_x, cas_y);
        scatter(&mut grid, width, hl, 1 - cas_x, cas_y);
        scatter(&mut grid, width, lh, cas_x, 1 - cas_y);
        scatter(&mut grid, width, hh, 1 - cas_x, 1 - cas_y);
        if width > 0 {
            for row in grid.chunks_exact_mut(width) {
                kernel(row, cas_x);
            }
        }
        let mut column = vec![T::default(); height];
        for x in 0..width {
            for (y, slot) in column.iter_mut().enumerate() {
                *slot = grid[y * width + x];
            }
            kernel(&mut column, cas_y);
            for (y, &value) in column.iter().enumerate() {
                grid[y * width + x] = value;
            }
        }
        Band {
            origin: (u0, v0),
            width,
            height,
            data: grid,
        }
    }

    fn old_reconstruct<T: Copy + Default, F: Fn(&mut [T], usize)>(
        bands: &Bands<T>,
        kernel: F,
    ) -> Band<T> {
        let mut ll = bands.ll.clone();
        for detail in &bands.levels {
            ll = merge(&ll, detail, &kernel);
        }
        ll
    }

    /// xorshift64, so the cases are the same on every run.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    /// The band `[x0, x1) x [y0, y1)` with random samples.
    fn band<T>(
        x0: u32,
        x1: u32,
        y0: u32,
        y1: u32,
        rng: &mut Rng,
        sample: &dyn Fn(u64) -> T,
    ) -> Band<T> {
        let (width, height) = ((x1 - x0) as usize, (y1 - y0) as usize);
        Band {
            origin: (x0, y0),
            width,
            height,
            data: (0..width * height).map(|_| sample(rng.next())).collect(),
        }
    }

    /// The subbands of `levels` levels over the resolution `[u0, u1) x [v0, v1)`,
    /// with the band bounds of ISO Eq. B-15: low-pass `ceil(u / 2)`, high-pass
    /// `ceil((u - 1) / 2)`.
    fn pyramid<T>(
        (mut u0, mut u1, mut v0, mut v1): (u32, u32, u32, u32),
        levels: usize,
        rng: &mut Rng,
        sample: &dyn Fn(u64) -> T,
    ) -> Bands<T> {
        let low = |v: u32| v.div_ceil(2);
        let high = |v: u32| if v == 0 { 0 } else { (v - 1).div_ceil(2) };
        let mut details = Vec::new();
        for _ in 0..levels {
            details.push(DetailBands {
                hl: band(high(u0), high(u1), low(v0), low(v1), rng, sample),
                lh: band(low(u0), low(u1), high(v0), high(v1), rng, sample),
                hh: band(high(u0), high(u1), high(v0), high(v1), rng, sample),
            });
            (u0, u1, v0, v1) = (low(u0), low(u1), low(v0), low(v1));
        }
        details.reverse();
        Bands {
            ll: band(u0, u1, v0, v1, rng, sample),
            levels: details,
        }
    }

    /// The driver against the interleaved scatter with the
    /// [`reflect`](super::reference::reflect) kernels on one resolution,
    /// bit for bit on both filters.
    fn check(area: (u32, u32, u32, u32), levels: usize, seed: u64) {
        let int = |r: u64| (r % 4001) as i32 - 2000;
        let bands = pyramid(area, levels, &mut Rng(seed), &int);
        let old = old_reconstruct(&bands, inverse_5_3);
        assert_eq!(
            old,
            reconstruct::<Reversible53>(bands),
            "5/3 {area:?} {levels} levels"
        );
        let real = |r: u64| ((r % 100_001) as f32 - 50_000.0) / 7.0;
        let bands = pyramid(area, levels, &mut Rng(seed), &real);
        let old = old_reconstruct(&bands, inverse_9_7);
        let new = reconstruct::<Irreversible97>(bands);
        assert_eq!(
            (old.origin, old.width, old.height),
            (new.origin, new.width, new.height)
        );
        assert!(
            old.data
                .iter()
                .zip(&new.data)
                .all(|(a, b)| a.to_bits() == b.to_bits()),
            "9/7 {area:?} {levels} levels"
        );
    }

    /// Grids at least `WHOLE_ROWS` wide, whose finest level lifts whole
    /// rows: widths around it and well past it, on heights from one sample
    /// up, at every origin modulo 2 and 0 to 3 levels, so the coarser levels
    /// take the column batches.
    #[test]
    fn wide_grids_match_the_interleaved_scatter() {
        use super::WHOLE_ROWS;
        let w = WHOLE_ROWS as u32;
        let mut seed = 7;
        for width in [w - 1, w, w + 1, w + 3, 2 * w + 5] {
            for height in [1u32, 2, 3, 5, 17, 40] {
                for (u0, v0) in [(0u32, 0u32), (1, 0), (0, 1), (1, 1)] {
                    for levels in 0..=3 {
                        seed += 1;
                        check((u0, u0 + width, v0, v0 + height), levels, seed);
                    }
                }
            }
        }
    }

    /// Every resolution up to 18 x 18 samples, at every origin modulo 4 on
    /// both axes, at 0 to 7 levels. That covers one-sample and empty bands,
    /// odd and even band sizes at both parities. Wider grids, up to 65
    /// samples, follow on short heights.
    #[test]
    fn every_small_grid_matches_the_interleaved_scatter() {
        let mut cases = 0;
        let mut seed = 1;
        let shapes = (0..=18u32)
            .flat_map(|w| (0..=18u32).map(move |h| (w, h)))
            .chain(
                (23..=41u32)
                    .chain([47, 48, 49, 64, 65])
                    .flat_map(|w| [1u32, 2, 3, 9].map(|h| (w, h))),
            );
        for (w, h) in shapes {
            for (u0, v0) in (0..4u32).flat_map(|u| (0..4u32).map(move |v| (u, v))) {
                for levels in 0..=7 {
                    seed += 1;
                    check((u0, u0 + w, v0, v0 + h), levels, seed);
                    cases += 1;
                }
            }
        }
        assert_eq!(cases, (19 * 19 + 24 * 4) * 16 * 8);
    }

    /// One case in four is at most two samples wide on an axis, and up to
    /// seven levels take a 40-sample resolution down to one sample and past
    /// it to empty bands, at odd and even origins alike.
    #[test]
    fn block_merge_matches_the_interleaved_scatter() {
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        for _ in 0..4000 {
            let span = |rng: &mut Rng| {
                let start = rng.below(70) as u32;
                let reach = if rng.below(4) == 0 { 3 } else { 40 };
                (start, start + rng.below(reach) as u32)
            };
            let (u0, u1) = span(&mut rng);
            let (v0, v1) = span(&mut rng);
            let levels = rng.below(8) as usize;
            let seed = rng.next() | 1;
            let area = (u0, u1, v0, v1);

            let int = |r: u64| (r % 4001) as i32 - 2000;
            let bands = pyramid(area, levels, &mut Rng(seed), &int);
            let old = old_reconstruct(&bands, inverse_5_3);
            assert_eq!(
                old,
                reconstruct::<Reversible53>(bands),
                "5/3 {area:?} {levels} levels"
            );

            let real = |r: u64| ((r % 100_001) as f32 - 50_000.0) / 7.0;
            let bands = pyramid(area, levels, &mut Rng(seed), &real);
            let old = old_reconstruct(&bands, inverse_9_7);
            let new = reconstruct::<Irreversible97>(bands);
            assert_eq!(
                (old.origin, old.width, old.height),
                (new.origin, new.width, new.height)
            );
            assert!(
                old.data
                    .iter()
                    .zip(&new.data)
                    .all(|(a, b)| a.to_bits() == b.to_bits()),
                "9/7 {area:?} {levels} levels"
            );
        }
    }
}
