//! `Image::x_offset` and `Image::y_offset`: the image area's origin, on the
//! grid of `Image::width` and `Image::height`.
//!
//! A whole decode gives `SIZ`'s `XOsiz` and `YOsiz`, read here straight from
//! the bytes rather than through the decoder's own parser. A reduction of `r`
//! levels gives `ceil(XOsiz / 2^r)`, and a window or a tile gives its own
//! top-left corner, reduced the same way. Either way
//! `x_offset..x_offset + width` is the image area, so each component's size
//! follows from the origin and size alone (ISO/IEC 15444-1 B.2):
//! `ceil(x1 / dx) - ceil(x0 / dx)` with `x0 = x_offset` and
//! `x1 = x_offset + width`.
//!
//! The whole-decode origins of the named fixtures are as `opj_dump -i` prints
//! them (`x0`, `y0`). Under a reduction or a window OpenJPEG reports another
//! origin (see `docs/openjpeg-departures.md`, "The image origin under a
//! reduction"), so the reduced values here follow B.5, not OpenJPEG.

mod support;

use std::path::{Path, PathBuf};

use rust_j2k::{
    ColorOutput, DecodeOptions, Image, IncrementalDecoder, Region, Window, decode_with,
    read_header, read_header_with,
};

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn read(path: impl AsRef<Path>) -> Vec<u8> {
    let path = path.as_ref();
    std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The files of `dir` with extension `ext`, sorted.
fn files(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == ext))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no .{ext} files in {}", dir.display());
    files
}

/// `(XOsiz, YOsiz)` of the first codestream in `bytes`, read from the bytes:
/// `SOC` then `SIZ`, whose body is `Lsiz Rsiz Xsiz Ysiz XOsiz YOsiz ...`.
fn siz_origin(bytes: &[u8]) -> (u32, u32) {
    let at = bytes
        .windows(4)
        .position(|w| w == [0xFF, 0x4F, 0xFF, 0x51])
        .expect("an SOC marker followed by SIZ");
    let field = |offset: usize| {
        let start = at + 4 + offset;
        u32::from_be_bytes(bytes[start..start + 4].try_into().unwrap())
    };
    (field(12), field(16))
}

fn ceil_div(value: u32, by: u32) -> u32 {
    value.div_ceil(by)
}

/// `value` at `reduction` levels down: `ceil(value / 2^reduction)`.
fn reduced(value: u32, reduction: u8) -> u32 {
    ceil_div(value, 1 << reduction)
}

/// Every component of `image` has the size its sub-sampling gives on the area
/// `x_offset..x_offset + width` by `y_offset..y_offset + height`.
fn assert_components_follow_origin(image: &Image, what: &str) {
    let (x0, y0) = (image.x_offset, image.y_offset);
    let (x1, y1) = (x0 + image.width, y0 + image.height);
    for (index, component) in image.components.iter().enumerate() {
        let (dx, dy) = (
            u32::from(component.x_sampling),
            u32::from(component.y_sampling),
        );
        assert_eq!(
            (component.width, component.height),
            (
                ceil_div(x1, dx) - ceil_div(x0, dx),
                ceil_div(y1, dy) - ceil_div(y0, dy)
            ),
            "{what}: component {index} ({dx}x{dy} sub-sampling) on the area \
             {x0}..{x1} by {y0}..{y1}"
        );
    }
}

/// `bytes` decoded under `options`, with the origin checked against
/// `expected` and the components against the origin.
fn decode_at(bytes: &[u8], options: &DecodeOptions, expected: (u32, u32), what: &str) -> Image {
    let image = decode_with(bytes, options).unwrap_or_else(|e| panic!("{what}: {e}"));
    assert_eq!((image.x_offset, image.y_offset), expected, "{what}: origin");
    assert_components_follow_origin(&image, what);
    image
}

/// Every Part 1 and JP2 conformance file, decoded whole, has `SIZ`'s origin,
/// which is also `read_header`'s `image_area` corner. The Part 1 files are
/// decoded at every reduction they allow too.
#[test]
fn conformance_origin_is_siz_offset() {
    if support::skip::excluded() {
        return;
    }
    let corpus = fixtures().join("conformance");
    let mut offset = 0;
    let mut paths = files(&corpus.join("codestreams"), "j2k");
    let part1 = paths.len();
    paths.extend(files(&corpus.join("jp2/files"), "jp2"));
    for (n, path) in paths.iter().enumerate() {
        let what = path.file_name().unwrap().to_string_lossy();
        let bytes = read(path);
        let (x0, y0) = siz_origin(&bytes);
        if (x0, y0) != (0, 0) {
            offset += 1;
        }
        let header = read_header(&bytes).unwrap_or_else(|e| panic!("{what}: {e}"));
        assert_eq!(
            (header.image_area.x0, header.image_area.y0),
            (x0, y0),
            "{what}: read_header's image_area"
        );
        let image = decode_at(&bytes, &DecodeOptions::default(), (x0, y0), &what);
        assert_eq!(
            (image.width, image.height),
            (
                header.image_area.x1 - header.image_area.x0,
                header.image_area.y1 - header.image_area.y0
            ),
            "{what}: the size"
        );
        if n >= part1 {
            continue;
        }
        for r in 1..=header.max_reduction {
            let options = DecodeOptions::default().with_resolution_reduction(r);
            decode_at(
                &bytes,
                &options,
                (reduced(x0, r), reduced(y0, r)),
                &format!("{what} at r = {r}"),
            );
        }
    }
    // p1_01 (5, 128), p1_05 (17, 12) and p1_07 (4, 0).
    assert_eq!(offset, 3, "the files with an origin off (0, 0)");
}

/// The HTJ2K conformance codestreams, decoded at their largest reduction
/// (cheap, and the origin rounds there), have the reduced `SIZ` origin.
#[test]
fn ht_conformance_origin_at_max_reduction() {
    if support::skip::excluded() {
        return;
    }
    for path in files(&fixtures().join("conformance/ht/codestreams"), "j2k") {
        let what = path.file_name().unwrap().to_string_lossy();
        let bytes = read(&path);
        let (x0, y0) = siz_origin(&bytes);
        let r = read_header(&bytes)
            .unwrap_or_else(|e| panic!("{what}: {e}"))
            .max_reduction;
        let options = DecodeOptions::default().with_resolution_reduction(r);
        decode_at(
            &bytes,
            &options,
            (reduced(x0, r), reduced(y0, r)),
            &format!("{what} at r = {r}"),
        );
    }
}

/// The sYCC fixtures, with origins (5, 3) and (6, 2) and sub-sampled chroma:
/// as coded, as sRGB (which replicates the chroma to full size), and with a
/// component subset, at full size and one and two levels down. Odd origins
/// tell `ceil` from `floor`: (5, 3) one level down is (3, 2), not (2, 1).
#[test]
fn sycc_origin_on_the_reduced_grid() {
    let cases = [
        ("jp2_sycc_420_odd", (5, 3)),
        ("jp2_sycc_422_odd", (5, 3)),
        ("jp2_sycc_420_tiled", (5, 3)),
        ("jp2_sycc_420_even", (6, 2)),
        ("jp2_sycc_422_even", (6, 2)),
    ];
    for (name, (x0, y0)) in cases {
        let bytes = read(fixtures().join(format!("{name}.jp2")));
        assert_eq!(siz_origin(&bytes), (x0, y0), "{name}: SIZ");
        // The sYCC fixtures allow one level down.
        for r in 0..=1 {
            let expected = (reduced(x0, r), reduced(y0, r));
            let base = DecodeOptions::default().with_resolution_reduction(r);
            decode_at(&bytes, &base, expected, &format!("{name} at r = {r}"));
            decode_at(
                &bytes,
                &base.clone().with_color(ColorOutput::Srgb),
                expected,
                &format!("{name} as sRGB at r = {r}"),
            );
            let image = decode_at(
                &bytes,
                &base.clone().with_components(Some(vec![2])),
                expected,
                &format!("{name}, component 2, at r = {r}"),
            );
            assert!(image.components[0].x_sampling > 1, "{name}: sub-sampled");
        }
    }
    let bytes = read(fixtures().join("jp2_sycc_420_odd.jp2"));
    let at_r1 = DecodeOptions::default().with_resolution_reduction(1);
    decode_at(&bytes, &at_r1, (3, 2), "jp2_sycc_420_odd at r = 1, by hand");
    let bytes = read(fixtures().join("jp2_sycc_420_even.jp2"));
    decode_at(
        &bytes,
        &at_r1,
        (3, 1),
        "jp2_sycc_420_even at r = 1, by hand",
    );
}

/// A JP2 palette over a sub-sampled component keeps the components on the
/// origin's grid, as coded and as sRGB.
#[test]
fn palette_channels_follow_the_origin() {
    for name in [
        "jp2_palette_subsampled_big_first",
        "jp2_palette_subsampled_small_first",
        "jp2_cdef_palette",
    ] {
        let bytes = read(fixtures().join(format!("{name}.jp2")));
        let origin = siz_origin(&bytes);
        decode_at(&bytes, &DecodeOptions::default(), origin, name);
        decode_at(
            &bytes,
            &DecodeOptions::default().with_color(ColorOutput::Srgb),
            origin,
            &format!("{name} as sRGB"),
        );
    }
}

/// A window's origin is its top-left corner, cut to the image area, then
/// reduced like the image's. `offset_subsampled_lossless.j2k` has origin
/// (5, 3) and sub-sampled components.
#[test]
fn window_origin_is_its_corner() {
    for name in [
        "offset_odd_lossless",
        "offset_subsampled_lossless",
        "offset_tiled_lossless",
    ] {
        let bytes = read(fixtures().join(format!("{name}.j2k")));
        assert_eq!(siz_origin(&bytes), (5, 3), "{name}: SIZ");
        for r in 0..=2 {
            let at = |window: Window| {
                DecodeOptions::default()
                    .with_resolution_reduction(r)
                    .with_region(Region::Window(window))
            };
            // An odd corner inside the image.
            decode_at(
                &bytes,
                &at(Window::new(11, 7, 40, 33)),
                (reduced(11, r), reduced(7, r)),
                &format!("{name}, window at (11, 7), r = {r}"),
            );
            // A window that starts before the origin starts at it.
            decode_at(
                &bytes,
                &at(Window::new(0, 0, 30, 30)),
                (reduced(5, r), reduced(3, r)),
                &format!("{name}, window at (0, 0), r = {r}"),
            );
            // The header under the same options has the image's size.
            let image = decode_with(&bytes, &at(Window::new(11, 7, 40, 33))).unwrap();
            let header = read_header_with(&bytes, &at(Window::new(11, 7, 40, 33))).unwrap();
            assert_eq!((image.width, image.height), (header.width, header.height));
        }
    }
    // A window of a conformance file with origin (17, 12).
    if support::skip::excluded() {
        return;
    }
    let bytes = read(fixtures().join("conformance/codestreams/p1_05.j2k"));
    for r in 0..=2 {
        let options = DecodeOptions::default()
            .with_resolution_reduction(r)
            .with_region(Region::Window(Window::new(21, 13, 100, 90)));
        decode_at(
            &bytes,
            &options,
            (reduced(21, r), reduced(13, r)),
            &format!("p1_05, window at (21, 13), r = {r}"),
        );
    }
}

/// A tile's origin is the tile's top-left corner on the reference grid,
/// reduced like the image's. The first tile starts at the image origin.
#[test]
fn tile_origin_is_its_corner() {
    let bytes = read(fixtures().join("offset_tiled_lossless.j2k"));
    let tiles = read_header(&bytes).unwrap().tiles;
    assert_eq!(tiles.count(), 9);
    // Two levels down, the bottom tiles hold no sample.
    for r in 0..=1 {
        for index in 0..tiles.count() {
            let area = tiles.tile(index).unwrap();
            let options = DecodeOptions::default()
                .with_resolution_reduction(r)
                .with_region(Region::Tile(index));
            decode_at(
                &bytes,
                &options,
                (reduced(area.x0, r), reduced(area.y0, r)),
                &format!("tile {index} at r = {r}"),
            );
        }
        let first = DecodeOptions::default()
            .with_resolution_reduction(r)
            .with_region(Region::Tile(0));
        decode_at(&bytes, &first, (reduced(5, r), reduced(3, r)), "tile 0");
    }
}

/// With `strict` off, a codestream cut short keeps its origin.
#[test]
fn partial_decode_keeps_the_origin() {
    let bytes = read(fixtures().join("offset_tiled_lossless.j2k"));
    let cut = &bytes[..bytes.len() * 2 / 3];
    for r in 0..=1 {
        let options = DecodeOptions::default()
            .with_strict(false)
            .with_resolution_reduction(r);
        let image = decode_at(
            cut,
            &options,
            (reduced(5, r), reduced(3, r)),
            &format!("cut at r = {r}"),
        );
        assert!(!image.report.is_complete(), "the cut loses data");
    }
}

/// An incremental decoder's images carry the origin of the options they were
/// decoded under, as `decode_with` gives it: a frame of part of the bytes,
/// the frame of all of them, and `finish`.
#[test]
fn incremental_frames_carry_the_origin() {
    let bytes = read(fixtures().join("offset_tiled_lossless.j2k"));
    let cases = [
        (DecodeOptions::default(), (5, 3)),
        (
            DecodeOptions::default().with_resolution_reduction(1),
            (3, 2),
        ),
        (
            DecodeOptions::default()
                .with_resolution_reduction(1)
                .with_region(Region::Window(Window::new(11, 7, 40, 33))),
            (6, 4),
        ),
    ];
    for (options, expected) in cases {
        let mut decoder = IncrementalDecoder::new(options.clone()).unwrap();
        decoder.feed(&bytes[..bytes.len() / 2]);
        let partial = decoder.refine().unwrap().image().expect("a frame");
        assert!(
            !partial.report.is_complete(),
            "{options:?}: part of the bytes"
        );
        assert_eq!(
            (partial.x_offset, partial.y_offset),
            expected,
            "{options:?}"
        );
        assert_components_follow_origin(&partial, "an incremental frame");
        decoder.feed(&bytes[bytes.len() / 2..]);
        let whole = decoder.refine().unwrap().image().expect("the last frame");
        assert_eq!((whole.x_offset, whole.y_offset), expected, "{options:?}");
        assert_eq!(whole, decode_with(&bytes, &options).unwrap());
        let finished = decoder.finish().unwrap();
        assert_eq!(
            (finished.x_offset, finished.y_offset),
            expected,
            "{options:?}"
        );
    }
}

/// `Image::new` places the area at (0, 0).
#[test]
fn new_is_at_the_origin() {
    let image = Image::new(1, 1, Vec::new());
    assert_eq!((image.x_offset, image.y_offset), (0, 0));
}
