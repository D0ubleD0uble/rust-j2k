//! The encoder sweep: every input and option set the encoder is graded on.
//!
//! A [`Case`] is one input under one [`Settings`]. The lists are committed
//! here, one axis at a time on a base input, so a case's id is stable and the
//! snapshots in `tests/fixtures/encode/` can be checked against the sweep.
//! Each later step adds its options' axes: a field on [`Settings`] whose
//! default leaves every existing label alone, and the cases that use it.
//!
//! [`Settings`] is the harness's own description of an encode, not the
//! library's options type. `tests/support/encode.rs` turns one into a call to
//! the encoder, so the sweep and its ids do not change when the API does.

use std::path::{Path, PathBuf};

use rust_j2k::Image;

use super::pgx::parse_pgx;
use super::synth_image::{Pattern, Spec};

/// The wavelet and quantization path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Transform {
    /// 5/3, no quantization (`opj_compress` with no `-I`).
    #[default]
    Reversible,
    /// 9/7 with expounded steps (`opj_compress -I`).
    Irreversible,
}

/// How many bytes to keep.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Rate {
    /// Every coding pass.
    #[default]
    AllPasses,
    /// One layer per entry, at a cumulative target in bits per pixel of the
    /// image area, headers included.
    Bpp(Vec<f64>),
    /// One layer per entry, at a cumulative compression ratio against the
    /// sum over components of `w · h · depth / 8`.
    Ratio(Vec<f64>),
}

/// One option set. `None` and the variants' defaults mean the encoder's
/// default, which mirrors `opj_compress` (docs/roadmap-phase5.md, "Which
/// defaults to mirror").
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    pub transform: Transform,
    pub rate: Rate,
    /// Decomposition levels; `None` is `min(5, what the image allows)`.
    pub levels: Option<u8>,
    /// Code-block width and height; `None` is 64×64.
    pub block: Option<(u32, u32)>,
    /// Tile width and height; `None` is one tile.
    pub tile: Option<(u32, u32)>,
    /// The multi-component transform; `None` is on for 3 or more components.
    pub mct: Option<bool>,
}

impl Settings {
    pub fn irreversible() -> Self {
        Self {
            transform: Transform::Irreversible,
            ..Self::default()
        }
    }

    /// The settings' part of a case id: each field that is not the default,
    /// in a fixed order, joined by commas, or `default`. A new field adds a
    /// term only where it is set, so existing ids stay the same.
    pub fn label(&self) -> String {
        let mut terms = Vec::new();
        if self.transform == Transform::Irreversible {
            terms.push("9-7".to_string());
        }
        match &self.rate {
            Rate::AllPasses => {}
            Rate::Bpp(layers) => terms.push(format!("bpp={}", list(layers))),
            Rate::Ratio(layers) => terms.push(format!("ratio={}", list(layers))),
        }
        if let Some(levels) = self.levels {
            terms.push(format!("levels={levels}"));
        }
        if let Some((w, h)) = self.block {
            terms.push(format!("block={w}x{h}"));
        }
        if let Some((w, h)) = self.tile {
            terms.push(format!("tile={w}x{h}"));
        }
        if let Some(mct) = self.mct {
            terms.push(format!("mct={}", u8::from(mct)));
        }
        if terms.is_empty() {
            "default".to_string()
        } else {
            terms.join(",")
        }
    }

    /// Whether a lossless decode is expected: reversible, every pass.
    pub fn lossless(&self) -> bool {
        self.transform == Transform::Reversible && self.rate == Rate::AllPasses
    }
}

fn list(values: &[f64]) -> String {
    values
        .iter()
        .map(|v| v.to_string())
        .collect::<Vec<_>>()
        .join(":")
}

/// Where a case's samples come from.
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    /// A seeded synthetic image.
    Synthetic(Spec),
    /// A committed codestream under `tests/fixtures/`, decoded by this
    /// decoder, which the conformance suite grades against OpenJPEG.
    Decoded(String),
    /// An ISO/IEC 15444-4 reference image,
    /// `tests/fixtures/conformance/references/<name>.pgx`.
    Part4(String),
}

impl Input {
    pub fn id(&self) -> String {
        match self {
            Input::Synthetic(spec) => spec.id(),
            Input::Decoded(rel) => format!("fixture-{}", stem(rel)),
            Input::Part4(name) => format!("part4-{name}"),
        }
    }

    /// The input as an image. Panics when a committed file is missing or does
    /// not decode: the sweep's inputs are part of the corpus.
    pub fn load(&self) -> Image {
        match self {
            Input::Synthetic(spec) => spec.generate(),
            Input::Decoded(rel) => {
                let path = fixtures().join(rel);
                let bytes =
                    std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
                rust_j2k::decode(&bytes).unwrap_or_else(|e| panic!("decode {rel}: {e}"))
            }
            Input::Part4(name) => {
                let path = references().join(format!("{name}.pgx"));
                let bytes =
                    std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
                let pgx = parse_pgx(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
                let component = rust_j2k::Component::new(
                    pgx.width,
                    pgx.height,
                    pgx.bit_depth,
                    pgx.signed,
                    1,
                    1,
                    pgx.samples,
                );
                Image::new(pgx.width, pgx.height, vec![component])
            }
        }
    }
}

fn stem(rel: &str) -> &str {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    name.strip_suffix(".j2k").unwrap_or(name)
}

/// One input under one option set.
#[derive(Clone, Debug, PartialEq)]
pub struct Case {
    pub input: Input,
    pub settings: Settings,
}

impl Case {
    pub fn new(input: Input, settings: Settings) -> Self {
        Self { input, settings }
    }

    /// `<input id>@<settings label>`.
    pub fn id(&self) -> String {
        format!("{}@{}", self.input.id(), self.settings.label())
    }
}

pub fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn references() -> PathBuf {
    fixtures().join("conformance/references")
}

/// The committed snapshot directory.
pub fn snapshots() -> PathBuf {
    fixtures().join("encode")
}

/// Every `tests/fixtures/*_lossless.j2k`, and the GRIB2 codestreams, by path
/// under `tests/fixtures/`, sorted.
pub fn decoded_inputs() -> Vec<String> {
    let mut rels: Vec<String> = std::fs::read_dir(fixtures())
        .expect("read tests/fixtures")
        .map(|e| {
            e.expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|name| name.ends_with("_lossless.j2k"))
        .collect();
    rels.extend(GRIB2.iter().map(|s| s.to_string()));
    rels.sort();
    rels.dedup();
    rels
}

/// The GRIB2 codestreams: two grids from GRIB2 messages, OpenJPEG's 9/7
/// re-encode of one, and the GRIB2-shaped bench grid. `eta_lambert_lossless`
/// is also a `*_lossless.j2k`.
const GRIB2: [&str; 4] = [
    "jpeg2000_regular_latlon.j2k",
    "eta_lambert_lossless.j2k",
    "eta_lambert_irreversible.j2k",
    "bench/grib2_shape_1440x721_u16.j2k",
];

/// The 78 ISO/IEC 15444-4 reference images, by stem, sorted.
pub fn part4_inputs() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(references())
        .expect("read the Part 4 references")
        .map(|e| {
            e.expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter_map(|name| name.strip_suffix(".pgx").map(str::to_string))
        .collect();
    names.sort();
    assert_eq!(names.len(), 78, "the Part 4 reference images");
    names
}

/// The synthetic inputs every round-trip case list starts from: sizes,
/// patterns, component counts, sampling and depths, each varied alone from a
/// 64×64 one-component 8-bit image. Depths past 27 bits are in the reject
/// matrix, not here.
pub fn synthetic_inputs() -> Vec<Spec> {
    use Pattern::*;
    let mut specs = Vec::new();
    // Sizes: 1×1 to 1024×1024, odd, prime and thin.
    for (w, h) in [
        (1, 1),
        (2, 1),
        (1, 2),
        (3, 5),
        (7, 13),
        (16, 16),
        (17, 31),
        (1, 64),
        (64, 1),
        (127, 131),
        (256, 256),
        (1024, 1024),
    ] {
        specs.push(Spec::new(Noise, w, h));
    }
    // Patterns.
    for pattern in [Noise, Ramp, Checkerboard, Edges, Flat, MidRange] {
        specs.push(Spec::new(pattern, 64, 64));
    }
    // Component counts.
    for n in 2..=4 {
        specs.push(Spec::new(Noise, 64, 64).components(n));
    }
    // Sampling of components 1 and 2, on even and odd sizes.
    for (dx, dy) in [(2, 1), (2, 2)] {
        specs.push(Spec::new(Edges, 64, 64).components(3).sampling(dx, dy));
        specs.push(Spec::new(Edges, 33, 17).components(3).sampling(dx, dy));
    }
    // Unsigned depths to 24, the last that OpenJPEG writes right.
    for depth in [1, 4, 12, 16, 24] {
        specs.push(Spec::new(Noise, 32, 32).depth(depth, false));
    }
    // Signed depths at the ends.
    for depth in [1, 8, 16] {
        specs.push(Spec::new(Noise, 32, 32).depth(depth, true));
    }
    // High depths, graded by the source alone: each as noise, a mid-range
    // field and a min/max checkerboard.
    for pattern in [Noise, MidRange, Checkerboard] {
        for depth in [24, 25, 26, 27] {
            if (pattern, depth) != (Noise, 24) {
                specs.push(Spec::new(pattern, 32, 32).depth(depth, false));
            }
        }
    }
    for depth in 17..=27 {
        specs.push(Spec::new(Noise, 32, 32).depth(depth, true));
    }
    for pattern in [MidRange, Checkerboard] {
        for depth in [25, 26, 27] {
            specs.push(Spec::new(pattern, 32, 32).depth(depth, true));
        }
    }
    // Three components at 26 bits, the deepest the RCT allows.
    specs.push(Spec::new(Noise, 32, 32).components(3).depth(26, false));
    specs
}

/// The option axes, each varied alone on `base`: levels, code-block size
/// (1024×4, 4×1024 and 128×32 among them) and tile size.
pub fn option_axes() -> Vec<Settings> {
    let mut sets = Vec::new();
    for levels in [0, 1, 3, 6] {
        sets.push(Settings {
            levels: Some(levels),
            ..Settings::default()
        });
    }
    for block in [
        (4, 4),
        (16, 16),
        (32, 32),
        (128, 32),
        (32, 128),
        (1024, 4),
        (4, 1024),
    ] {
        sets.push(Settings {
            block: Some(block),
            ..Settings::default()
        });
    }
    for tile in [(16, 16), (37, 23), (64, 64), (128, 128)] {
        sets.push(Settings {
            tile: Some(tile),
            ..Settings::default()
        });
    }
    sets.push(Settings {
        mct: Some(false),
        ..Settings::default()
    });
    sets
}

/// The input the option axes run on: three 8-bit components of edges,
/// 150×100, so 6 levels, the 1024-wide blocks and four tile sizes all fit
/// and leave partial tiles and blocks.
pub fn axis_base() -> Spec {
    Spec::new(Pattern::Edges, 150, 100).components(3)
}

/// The round-trip cases (gate part 1), which are also the cross-decode cases
/// (gate part 2): every input at the default settings and, for the synthetic
/// inputs and the GRIB2 grids, at `-I` with every pass; then the option axes,
/// reversible and irreversible.
pub fn roundtrip_cases() -> Vec<Case> {
    let mut cases = Vec::new();
    for spec in synthetic_inputs() {
        let input = Input::Synthetic(spec);
        cases.push(Case::new(input.clone(), Settings::default()));
        cases.push(Case::new(input, Settings::irreversible()));
    }
    for rel in decoded_inputs() {
        let input = Input::Decoded(rel.clone());
        cases.push(Case::new(input.clone(), Settings::default()));
        if GRIB2.contains(&rel.as_str()) {
            cases.push(Case::new(input, Settings::irreversible()));
        }
    }
    for name in part4_inputs() {
        cases.push(Case::new(Input::Part4(name), Settings::default()));
    }
    let base = Input::Synthetic(axis_base());
    for settings in option_axes() {
        let irreversible = Settings {
            transform: Transform::Irreversible,
            ..settings.clone()
        };
        cases.push(Case::new(base.clone(), settings));
        cases.push(Case::new(base.clone(), irreversible));
    }
    cases
}

/// The bpp targets of the parity set, one layer each.
pub const PARITY_BPP: [f64; 5] = [0.125, 0.25, 0.5, 1.0, 2.0];

/// The four-layer ratios of the parity set, as `opj_compress -r 80,40,20,10`.
pub const PARITY_RATIOS: [f64; 4] = [80.0, 40.0, 20.0, 10.0];

/// Whether `image` is in the parity set: at least 2^16 pixels, so the
/// smallest target (0.125 bpp) is at least 1 KiB and above any header; both
/// sides at least 32, so five levels fit and the default needs no clamp;
/// and samples `opj_compress` reads exactly from its raw format, that is no
/// sub-sampling, one depth and sign, and at most 16 bits.
pub fn parity_eligible(image: &Image) -> bool {
    let first = &image.components[0];
    u64::from(image.width) * u64::from(image.height) >= 1 << 16
        && image.width.min(image.height) >= 32
        && first.bit_depth <= 16
        && image.components.iter().all(|c| {
            c.x_sampling == 1
                && c.y_sampling == 1
                && c.bit_depth == first.bit_depth
                && c.signed == first.signed
        })
}

/// The parity inputs (gate part 3): the eligible synthetic, decoded and
/// Part 4 inputs, and three synthetic images made for it.
pub fn parity_inputs() -> Vec<Input> {
    let mut inputs: Vec<Input> = vec![
        Input::Synthetic(Spec::new(Pattern::Edges, 512, 512).components(3)),
        Input::Synthetic(Spec::new(Pattern::Ramp, 512, 512).depth(12, false)),
        Input::Synthetic(Spec::new(Pattern::Noise, 256, 256).depth(16, false)),
    ];
    inputs.extend(synthetic_inputs().into_iter().map(Input::Synthetic));
    inputs.extend(decoded_inputs().into_iter().map(Input::Decoded));
    inputs.extend(part4_inputs().into_iter().map(Input::Part4));
    let mut seen = std::collections::BTreeSet::new();
    inputs.retain(|input| seen.insert(input.id()));
    inputs.retain(|input| parity_eligible(&input.load()));
    inputs
}

/// The parity cases: each parity input, 9/7, at each bpp with one layer and
/// at the four ratios.
pub fn parity_cases() -> Vec<Case> {
    let mut cases = Vec::new();
    for input in parity_inputs() {
        for bpp in PARITY_BPP {
            cases.push(Case::new(
                input.clone(),
                Settings {
                    rate: Rate::Bpp(vec![bpp]),
                    ..Settings::irreversible()
                },
            ));
        }
        cases.push(Case::new(
            input,
            Settings {
                rate: Rate::Ratio(PARITY_RATIOS.to_vec()),
                ..Settings::irreversible()
            },
        ));
    }
    cases
}

/// Each layer's target in bytes, as the encoder defines it (decision 2):
/// `bpp · width · height / 8` over the image area, or the sum over
/// components of `w · h · depth / 8` over the ratio. `None` for every pass.
pub fn target_bytes(image: &Image, rate: &Rate) -> Option<Vec<f64>> {
    match rate {
        Rate::AllPasses => None,
        Rate::Bpp(layers) => {
            let pixels = f64::from(image.width) * f64::from(image.height);
            Some(layers.iter().map(|bpp| bpp * pixels / 8.0).collect())
        }
        Rate::Ratio(layers) => {
            let raw: f64 = image
                .components
                .iter()
                .map(|c| f64::from(c.width) * f64::from(c.height) * f64::from(c.bit_depth) / 8.0)
                .sum();
            Some(layers.iter().map(|ratio| raw / ratio).collect())
        }
    }
}

/// The `opj_compress -r` ratio that asks OpenJPEG 2.5.0 for `bytes`.
/// `opj_j2k_update_rates` (`j2k.c`) aims one tile at `numcomps · prec0 · W ·
/// H / (8 · dx0 · dy0 · ratio)` bytes, reading component 0 alone.
pub fn opj_ratio(image: &Image, bytes: f64) -> f64 {
    let first = &image.components[0];
    let numerator = f64::from(image.components.len() as u32)
        * f64::from(first.bit_depth)
        * f64::from(image.width)
        * f64::from(image.height);
    numerator / (8.0 * f64::from(first.x_sampling) * f64::from(first.y_sampling) * bytes)
}

/// The `opj_compress` arguments that mean `settings` on `image`, less `-i`,
/// `-o` and the raw format. `opj_compress` defaults to every value the
/// encoder defaults to, except that it refuses where the encoder clamps the
/// levels, so a case left at the default levels must fit five.
pub fn opj_compress_args(image: &Image, settings: &Settings) -> Vec<String> {
    let mut args = Vec::new();
    if settings.transform == Transform::Irreversible {
        args.push("-I".to_string());
    }
    if let Some(targets) = target_bytes(image, &settings.rate) {
        let ratios: Vec<String> = targets
            .iter()
            .map(|&bytes| format!("{:.6}", opj_ratio(image, bytes)))
            .collect();
        args.push("-r".to_string());
        args.push(ratios.join(","));
    }
    if let Some(levels) = settings.levels {
        args.push("-n".to_string());
        args.push((u32::from(levels) + 1).to_string());
    }
    if let Some((w, h)) = settings.block {
        args.push("-b".to_string());
        args.push(format!("{w},{h}"));
    }
    if let Some((w, h)) = settings.tile {
        args.push("-t".to_string());
        args.push(format!("{w},{h}"));
    }
    if let Some(mct) = settings.mct {
        args.push("-mct".to_string());
        args.push(if mct { "1" } else { "0" }.to_string());
    }
    args
}
