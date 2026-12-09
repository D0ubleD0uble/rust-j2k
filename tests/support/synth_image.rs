//! Seeded synthetic images, the generated inputs of the encoder sweep.
//!
//! An image is fully named by its [`Spec`], so the sweep commits specs, not
//! images, and `scripts/gen-encoder-*.py` get the same samples by running the
//! sweep's dump test. The generator is a 64-bit linear congruential stream:
//! changing it changes every synthetic input, and the snapshots must then be
//! regenerated.

use rust_j2k::{Component, Image};

/// What the samples look like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pattern {
    /// Uniform noise over the whole range.
    Noise,
    /// A diagonal ramp from the minimum to the maximum.
    Ramp,
    /// Minimum and maximum alternating sample by sample.
    Checkerboard,
    /// A flat field at the minimum with a centered rectangle and a diagonal
    /// line at the maximum: sharp edges and long runs.
    Edges,
    /// Every sample at the middle of the range.
    Flat,
    /// Noise of ±128 around the middle of the range.
    MidRange,
}

impl Pattern {
    pub fn name(self) -> &'static str {
        match self {
            Pattern::Noise => "noise",
            Pattern::Ramp => "ramp",
            Pattern::Checkerboard => "checker",
            Pattern::Edges => "edges",
            Pattern::Flat => "flat",
            Pattern::MidRange => "mid",
        }
    }
}

/// A synthetic image. Component 0 is never sub-sampled; `sampling` applies
/// to every other component, as chroma is in 4:2:2 (2×1) and 4:2:0 (2×2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spec {
    pub pattern: Pattern,
    pub width: u32,
    pub height: u32,
    pub components: u16,
    pub depth: u8,
    pub signed: bool,
    pub sampling: (u8, u8),
    pub seed: u64,
}

impl Spec {
    /// One unsigned 8-bit component of `pattern`, seed 1, no sub-sampling.
    pub const fn new(pattern: Pattern, width: u32, height: u32) -> Self {
        Self {
            pattern,
            width,
            height,
            components: 1,
            depth: 8,
            signed: false,
            sampling: (1, 1),
            seed: 1,
        }
    }

    pub const fn components(mut self, components: u16) -> Self {
        self.components = components;
        self
    }

    pub const fn depth(mut self, depth: u8, signed: bool) -> Self {
        self.depth = depth;
        self.signed = signed;
        self
    }

    pub const fn sampling(mut self, dx: u8, dy: u8) -> Self {
        self.sampling = (dx, dy);
        self
    }

    /// `synth-<pattern>-<w>x<h>-c<n>-<u|s><depth>`, with `-s<dx>x<dy>` when
    /// sub-sampled and `-seed<n>` when the seed is not 1.
    pub fn id(&self) -> String {
        let mut id = format!(
            "synth-{}-{}x{}-c{}-{}{}",
            self.pattern.name(),
            self.width,
            self.height,
            self.components,
            if self.signed { 's' } else { 'u' },
            self.depth
        );
        if self.sampling != (1, 1) {
            id.push_str(&format!("-s{}x{}", self.sampling.0, self.sampling.1));
        }
        if self.seed != 1 {
            id.push_str(&format!("-seed{}", self.seed));
        }
        id
    }

    /// The image. Each component has its own stream, seeded from `seed` and
    /// its index. Panics on a depth outside 1 to 31 unsigned or 1 to 32
    /// signed, which `i32` cannot hold.
    pub fn generate(&self) -> Image {
        assert!(
            (1..=31).contains(&self.depth) || (self.signed && self.depth == 32),
            "{}: depth out of range",
            self.id()
        );
        let (lo, hi) = range(self.depth, self.signed);
        let components = (0..self.components)
            .map(|c| {
                let (dx, dy) = if c == 0 { (1, 1) } else { self.sampling };
                let w = self.width.div_ceil(u32::from(dx));
                let h = self.height.div_ceil(u32::from(dy));
                let mut lcg = Lcg::new(self.seed, c);
                let mut samples = Vec::with_capacity(w as usize * h as usize);
                for y in 0..h {
                    for x in 0..w {
                        let v = sample(self.pattern, x, y, w, h, lo, hi, &mut lcg);
                        samples.push(i32::try_from(v).expect("in the i32 range"));
                    }
                }
                Component::new(w, h, self.depth, self.signed, dx, dy, samples)
            })
            .collect();
        Image::new(self.width, self.height, components)
    }
}

/// The lowest and highest sample of a depth and sign.
pub fn range(depth: u8, signed: bool) -> (i64, i64) {
    if signed {
        (-(1i64 << (depth - 1)), (1i64 << (depth - 1)) - 1)
    } else {
        (0, (1i64 << depth) - 1)
    }
}

#[allow(clippy::too_many_arguments)]
fn sample(
    pattern: Pattern,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    lo: i64,
    hi: i64,
    lcg: &mut Lcg,
) -> i64 {
    let span = hi - lo;
    let mid = lo + span / 2;
    match pattern {
        Pattern::Noise => lo + (lcg.next() % (span as u64 + 1)) as i64,
        Pattern::Ramp => {
            let steps = i64::from(w + h).saturating_sub(2).max(1);
            lo + ((i128::from(span) * i128::from(x + y)) / i128::from(steps)) as i64
        }
        Pattern::Checkerboard => {
            if (x + y).is_multiple_of(2) {
                lo
            } else {
                hi
            }
        }
        Pattern::Edges => {
            let in_rect = x >= w / 4 && x < w - w / 4 && y >= h / 4 && y < h - h / 4;
            let on_line = u64::from(x) * u64::from(h) / u64::from(w.max(1)) == u64::from(y);
            if in_rect != on_line { hi } else { lo }
        }
        Pattern::Flat => mid,
        Pattern::MidRange => (mid - 128 + (lcg.next() % 257) as i64).clamp(lo, hi),
    }
}

/// Knuth's MMIX linear congruential generator; the high bits are the output.
struct Lcg(u64);

impl Lcg {
    fn new(seed: u64, component: u16) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ u64::from(component).wrapping_add(1))
    }

    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 32
    }
}
