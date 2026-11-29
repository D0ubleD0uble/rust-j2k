//! The cost of calling `IncrementalDecoder::header` after every feed.
//!
//! The decoder keeps the walk of the tile-parts across calls, so a call
//! after each feed costs about one walk of the file in all, not one walk a
//! call. The 235 MB file of `docs/resource-bounds.md` is built here: 65535
//! tiles of 1024 x 1024 in a 255 x 257 grid, each over the precinct cap
//! under the main header and brought within by its first tile-part's `COD`,
//! with 255 tile-parts a tile, each tile's together. It is read through a
//! window of the last 6 rows, 1530 tiles, so the walk runs to the end.
//! Other tests read it with tile 0 over the cap, and with tile 1's own
//! header at fault as well, and one more builds a file whose count runs
//! out of its budget: there each call also walks the tile-parts for the
//! decode's error for them. Each test bounds the calls by a few times one
//! `read_header_with` of the whole file. The tests are ignored, as
//! they build large files; run them in release with
//! `cargo test --release --test incremental_header_cost -- --ignored
//! --nocapture`.

#[path = "support/header_oracle.rs"]
mod header_oracle;
#[path = "support/held.rs"]
mod held;
#[path = "support/inconsistent.rs"]
mod inconsistent;
#[path = "support/pieces.rs"]
mod pieces;
#[path = "support/replaceable.rs"]
mod replaceable;
#[path = "support/synth.rs"]
mod synth;

use std::time::{Duration, Instant};

use rust_j2k::{DecodeOptions, IncrementalDecoder, Region, Window, read_header_with};

/// The 235 MB file, with no `COD` in the first tile-part of tile `bare`,
/// which is then over the cap, and in that of tile `at_fault` a `COD` of
/// one level, under the main `QCD`'s one step for none.
fn many_tile_parts(bare: Option<u16>, at_fault: Option<u16>) -> Vec<u8> {
    let (side, columns, rows, parts) = (1024, 255, 257, 255);
    let mut cod = synth::cod_body(1, 0, 4, 0);
    cod[0] = 1;
    cod.push(0x00);
    let siz = synth::siz_body(
        [side * columns, side * rows, 0, 0, side, side, 0, 0],
        &[[7, 1, 1]],
    );
    let mut bytes = [
        vec![0xFF, 0x4F],
        synth::seg(0xFF51, &siz),
        synth::seg(0xFF52, &cod),
        synth::seg(0xFF5C, &synth::qcd_none_body(2, &[8])),
    ]
    .concat();
    let own = synth::seg(0xFF52, &synth::cod_body(1, 0, 4, 0));
    let one_level = synth::seg(0xFF52, &synth::cod_body(1, 1, 4, 0));
    let first = synth::tile_part(0, 0, parts, &own, &[0]);
    let rest = synth::tile_part(0, 1, parts, &[], &[]);
    bytes.reserve((columns * rows) as usize * (first.len() + 254 * rest.len()) + 2);
    for tile in 0..(columns * rows) as u16 {
        let header: &[u8] = if bare == Some(tile) {
            &[]
        } else if at_fault == Some(tile) {
            &one_level
        } else {
            &own
        };
        bytes.extend(synth::tile_part(tile, 0, parts, header, &[0]));
        for part in 1..parts {
            bytes.extend(synth::tile_part(tile, part, parts, &[], &[]));
        }
    }
    bytes.extend_from_slice(&[0xFF, 0xD9]);
    bytes
}

/// `components` gray components over a row of `width` tiles of 1x1 and a
/// row of `width` tiles of 1 x `tall`, with `levels` levels and precincts
/// of 1x1 at resolution 0 and 2x2 above. Every tile has a tile-part with no
/// `COD` or `COC` and no data. (`tests/tile_geometry_cap.rs` has the same.)
fn small_row_over_tall_row(components: usize, width: u32, tall: u32, levels: u8) -> Vec<u8> {
    let siz = synth::siz_body(
        [width, 2 * tall, 0, tall - 1, 1, tall, 0, 0],
        &vec![[7, 1, 1]; components],
    );
    let mut cod = synth::cod_body(1, levels, 0, 0);
    cod[0] = 1;
    cod.push(0x00);
    cod.extend(vec![0x11; usize::from(levels)]);
    let mut bytes = [
        vec![0xFF, 0x4F],
        synth::seg(0xFF51, &siz),
        synth::seg(0xFF52, &cod),
        synth::seg(
            0xFF5C,
            &synth::qcd_none_body(2, &vec![8; 3 * usize::from(levels) + 1]),
        ),
    ]
    .concat();
    for tile in 0..2 * width {
        bytes.extend(synth::tile_part(tile as u16, 0, 1, &[], &[]));
    }
    bytes.extend_from_slice(&[0xFF, 0xD9]);
    bytes
}

/// How many reads of the whole file, timed in the same test, the calls
/// after each feed may cost. They cost about 1 to 3; a walk from the start
/// on each call cost 45 to 130.
#[cfg(not(debug_assertions))]
const READS: u32 = 8;

/// Feed `bytes` to a decoder under `options` in pieces of `piece` bytes,
/// calling `header` after each, and return the calls, the time they took,
/// and the time of one `read_header_with` of the whole file. The last
/// call's answer must pass the `header_split` oracle on the whole file
/// ([`header_oracle::check`]): what `read_header_with` gives, or a hold
/// where more bytes can change that.
fn header_after_each_feed(
    bytes: &[u8],
    options: &DecodeOptions,
    piece: usize,
) -> (usize, Duration, Duration) {
    let mut decoder = IncrementalDecoder::new(options.clone()).expect("valid options");
    let mut spent = Duration::ZERO;
    let mut calls = 0;
    let mut last = None;
    for chunk in bytes.chunks(piece) {
        decoder.feed(chunk);
        let start = Instant::now();
        let header = decoder.header();
        spent += start.elapsed();
        calls += 1;
        last = Some(header);
    }
    let start = Instant::now();
    let _ = read_header_with(bytes, &options.clone().with_strict(false));
    let once = start.elapsed();
    header_oracle::check(&last.expect("one call"), bytes, options, "the last call");
    (calls, spent, once)
}

#[test]
#[ignore = "builds a 235 MB file; run in release"]
fn header_after_each_feed_of_a_235_mb_file_costs_about_one_walk() {
    let bytes = many_tile_parts(None, None);
    let window = Window::new(0, 1024 * 251, 1024 * 255, 1024 * 257);
    let options = DecodeOptions::default().with_region(Region::Window(window));
    for piece in [1 << 20, 1 << 18] {
        let (calls, spent, once) = header_after_each_feed(&bytes, &options, piece);
        eprintln!(
            "{} MB, {piece}-byte feeds: {calls} calls in {spent:?}, one read {once:?}",
            bytes.len() / 1_000_000
        );
        #[cfg(not(debug_assertions))]
        assert!(spent < READS * once, "{spent:?}, one read {once:?}");
    }
}

#[test]
#[ignore = "a measurement; run in release"]
fn header_after_each_feed_of_many_components_under_a_reduction() {
    let bytes = small_row_over_tall_row(1024, 400, 4096, 1);
    let options = DecodeOptions::default().with_resolution_reduction(1);
    for piece in [1 << 18, 1024, 256] {
        let (calls, spent, once) = header_after_each_feed(&bytes, &options, piece);
        eprintln!(
            "{} bytes, {piece}-byte feeds: {calls} calls in {spent:?}, one read {once:?}",
            bytes.len()
        );
    }
}

/// Each call refuses tile 0, read alone, and so walks the tile-parts fed
/// for the decode's error for them first. The walk goes on from where the
/// last call kept it: the calls at 1 MiB took 21.5 s with a walk from the
/// start on each.
#[test]
#[ignore = "builds a 235 MB file; run in release"]
fn header_after_each_feed_of_a_refused_tile_costs_about_one_walk() {
    let bytes = many_tile_parts(Some(0), None);
    let options = DecodeOptions::default().with_region(Region::Tile(0));
    let (calls, spent, once) = header_after_each_feed(&bytes, &options, 1 << 20);
    eprintln!(
        "{} MB, tile 0 refused: {calls} calls in {spent:?}, one read {once:?}",
        bytes.len() / 1_000_000
    );
    #[cfg(not(debug_assertions))]
    assert!(spent < READS * once, "{spent:?}, one read {once:?}");
}

/// The same with tile 1's own header at fault, which the decode's parse
/// refuses: the walk stops in tile 1's first tile-part and is kept there.
/// The calls hold the fault, as more bytes raise the cap, and the count
/// under the largest cap that decides so passes on the main header alone,
/// so it runs once. The calls at 1 MiB took 18.0 s with a walk from the
/// start for that tile's header on each, and 58 ms with that count and
/// the walk to the codestream's end at each, and take about 1.8 ms.
#[test]
#[ignore = "builds a 235 MB file; run in release"]
fn header_after_each_feed_of_a_tile_header_at_fault_costs_about_one_walk() {
    let bytes = many_tile_parts(Some(0), Some(1));
    let options = DecodeOptions::default().with_region(Region::Tile(0));
    let (calls, spent, once) = header_after_each_feed(&bytes, &options, 1 << 20);
    eprintln!(
        "{} MB, tile 1 at fault: {calls} calls in {spent:?}, one read {once:?}",
        bytes.len() / 1_000_000
    );
    #[cfg(not(debug_assertions))]
    assert!(spent < READS * once, "{spent:?}, one read {once:?}");
}

/// 65535 tiles of 8 x 16 of 4096 components, 255 tile-parts each (233
/// MB), the first 999 brought within the caps by their own `COD`. The
/// count of their own headers runs out of its budget, so each call walks
/// the tile-parts fed for the decode's error for them, and the header
/// reads. The calls at 1 MiB took 6.9 s with a walk from the start on each.
#[test]
#[ignore = "builds a 233 MB file; run in release"]
fn header_after_each_feed_past_the_budget_costs_about_one_walk() {
    let tiles: u32 = 65535;
    let parts = 255;
    let mut cod = synth::cod_body(1, 0, 0, 0);
    cod[0] = 1;
    cod.push(0x00);
    let siz = synth::siz_body([8 * tiles, 16, 0, 0, 8, 16, 0, 0], &vec![[7, 1, 1]; 4096]);
    let mut bytes = [
        vec![0xFF, 0x4F],
        synth::seg(0xFF51, &siz),
        synth::seg(0xFF52, &cod),
        synth::seg(0xFF5C, &synth::qcd_none_body(2, &[8])),
    ]
    .concat();
    let own = synth::seg(0xFF52, &synth::cod_body(1, 0, 0, 0));
    for tile in 0..tiles as u16 {
        let header: &[u8] = if tile < 999 { &own } else { &[] };
        bytes.extend(synth::tile_part(tile, 0, parts, header, &[]));
        for part in 1..parts {
            bytes.extend(synth::tile_part(tile, part, parts, &[], &[]));
        }
    }
    bytes.extend_from_slice(&[0xFF, 0xD9]);
    let window = Window::new(0, 0, 8000, 16);
    let options = DecodeOptions::default().with_region(Region::Window(window));
    let (calls, spent, once) = header_after_each_feed(&bytes, &options, 1 << 20);
    eprintln!(
        "{} MB, past the budget: {calls} calls in {spent:?}, one read {once:?}",
        bytes.len() / 1_000_000
    );
    #[cfg(not(debug_assertions))]
    assert!(spent < READS * once, "{spent:?}, one read {once:?}");
}

/// A gray JP2 file of one 4 x 4 component, then a last box of length 0 of
/// type `kind` after the codestream, holding `payload`.
fn jp2_then_open_box(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let siz = synth::siz_body([4, 4, 0, 0, 4, 4, 0, 0], &[[7, 1, 1]]);
    let mut codestream = vec![0xFF, 0x4F];
    codestream.extend(synth::seg(0xFF51, &siz));
    codestream.extend(synth::seg(0xFF52, &synth::cod_body(1, 0, 0, 0)));
    codestream.extend(synth::seg(0xFF5C, &synth::qcd_none_body(2, &[8])));
    codestream.extend(synth::tile_part(0, 0, 1, &[], &[0]));
    codestream.extend([0xFF, 0xD9]);
    let colr = synth::bx(b"colr", &synth::colr_enum(17));
    let mut bytes = synth::jp2_file(&[synth::ihdr_for(&codestream), colr], &[], &codestream, &[]);
    bytes.extend([0, 0, 0, 0]);
    bytes.extend(kind);
    bytes.extend(payload);
    bytes
}

/// A last box of length 0 after the codestream runs to the end of the
/// bytes fed, so each call reads it. A `jp2h` there of an `ihdr` and a
/// million 8-byte `free` children, or 15-byte `colr` children, has each
/// call go on with its children from the last whole one, and a `pclr` of
/// 1024 entries of 255 columns, then 8 MiB more, has each call reuse its
/// pass. Before this, fed 4 KiB at a time, they took 68 s, 132 s and 1.6 s;
/// now about 50 ms, 60 ms and 5 ms, about one read of each whole file.
#[test]
#[ignore = "builds files of 8 to 16 MB; run in release"]
fn header_after_each_feed_of_a_last_box_of_length_0_costs_about_one_walk() {
    let ihdr = synth::bx(b"ihdr", &synth::ihdr_payload(4, 4, 1, [7, 7, 0, 0]));
    let free = synth::bx(b"free", &[]);
    let colr = synth::bx(b"colr", &synth::colr_enum(17));
    let mut pclr = vec![4, 0, 255];
    pclr.extend([31; 255]);
    pclr.extend(vec![0; 1024 * 255 * 4]);
    pclr.extend(vec![0; 8 << 20]);
    let files = [
        (
            "jp2h of free",
            jp2_then_open_box(b"jp2h", &[ihdr.clone(), free.repeat(1 << 20)].concat()),
        ),
        (
            "jp2h of colr",
            jp2_then_open_box(b"jp2h", &[ihdr, colr.repeat(1 << 20)].concat()),
        ),
        ("pclr", jp2_then_open_box(b"pclr", &pclr)),
    ];
    let mut times = Vec::new();
    for (what, bytes) in files {
        let (calls, spent, once) = header_after_each_feed(&bytes, &DecodeOptions::default(), 4096);
        eprintln!(
            "{} bytes, {what} of length 0, 4096-byte feeds: {calls} calls in {spent:?}, one \
             read {once:?}",
            bytes.len()
        );
        times.push((what, spent, once));
    }
    #[cfg(not(debug_assertions))]
    {
        let over: Vec<_> = times
            .iter()
            .filter(|(_, spent, once)| *spent >= READS * *once)
            .collect();
        assert!(over.is_empty(), "{over:?}");
    }
}

/// The time of one `header` call on `bytes`, fed whole, taken over 256
/// calls after a first: what a call costs whatever was fed since the last.
#[cfg(not(debug_assertions))]
fn one_call(bytes: &[u8]) -> Duration {
    let mut decoder = IncrementalDecoder::new(DecodeOptions::default()).expect("valid options");
    decoder.feed(bytes);
    let _ = decoder.header();
    let start = Instant::now();
    for _ in 0..256 {
        let _ = decoder.header();
    }
    start.elapsed() / 256
}

/// A last box of length 0 after the codestream that the metadata reports
/// (`xml `, `uuid`, `jp2i`) runs to the end of the bytes fed, so its
/// contents can still change, and `header` leaves it out: no call copies
/// it. Fed 4 KiB at a time, 16 MiB of it took 4.4 to 5.0 s over 4097 calls
/// when each call copied it, about 0.5 of one read of the whole file a
/// call. Now the calls cost what a call costs on the file with the box
/// empty, some 2 µs each, and the box once: 6 to 14 ms in all, against one
/// read of 1.5 to 10 ms. With reads that short, the calls' own cost counts,
/// so the test allows `READS` reads plus twice that cost for each call. A
/// copy in each call costs some 100 µs a call and fails it.
#[test]
#[ignore = "builds files of 16 MiB; run in release"]
fn header_after_each_feed_of_a_reported_box_of_length_0_costs_about_one_read() {
    let payload = vec![b'x'; 16 << 20];
    let mut times = Vec::new();
    for kind in [b"xml ", b"uuid", b"jp2i"] {
        let bytes = jp2_then_open_box(kind, &payload);
        let (calls, spent, once) = header_after_each_feed(&bytes, &DecodeOptions::default(), 4096);
        #[cfg(not(debug_assertions))]
        let floor = one_call(&jp2_then_open_box(kind, &[]));
        #[cfg(debug_assertions)]
        let floor = Duration::ZERO;
        eprintln!(
            "{} bytes, `{}` of length 0, 4096-byte feeds: {calls} calls in {spent:?}, one \
             read {once:?}, one call on the empty box {floor:?}",
            bytes.len(),
            String::from_utf8_lossy(kind)
        );
        times.push((kind, calls, spent, once, floor));
    }
    #[cfg(not(debug_assertions))]
    {
        let over: Vec<_> = times
            .iter()
            .filter(|&&(_, calls, spent, once, floor)| {
                spent >= READS * once + 2 * calls as u32 * floor
            })
            .collect();
        assert!(over.is_empty(), "{over:?}");
    }
}

/// A million `xml ` boxes after the codestream, of 8 bytes (empty) or 9
/// (one byte), fed 4 KiB at a time. Each call reads the boxes fed since the
/// last and shares the lists of those before, while the caller still holds
/// the last header. When each call built the lists of every box so far, the
/// 2049 calls on the 8-byte boxes took about 7 s, about 400 reads of the
/// whole file; they take 37 ms, under one read (at a 1-minute load of about
/// 6). The test fails at `READS` reads, so a list rebuilt on each call
/// fails it.
#[test]
#[ignore = "builds files of 8 and 9 MiB; run in release"]
fn header_after_each_feed_of_a_million_xml_boxes_costs_about_one_read() {
    let mut times = Vec::new();
    for body in [&b""[..], b"x"] {
        let mut bytes = jp2_then_open_box(b"free", &[]);
        bytes.truncate(bytes.len() - 8);
        bytes.extend(synth::bx(b"xml ", body).repeat(1 << 20));
        let (calls, spent, once) = header_after_each_feed(&bytes, &DecodeOptions::default(), 4096);
        eprintln!(
            "{} bytes, a million {}-byte `xml ` boxes, 4096-byte feeds: {calls} calls in \
             {spent:?}, one read {once:?}",
            bytes.len(),
            8 + body.len()
        );
        times.push((body.len(), spent, once));
    }
    #[cfg(not(debug_assertions))]
    {
        let over: Vec<_> = times
            .iter()
            .filter(|(_, spent, once)| *spent >= READS * *once)
            .collect();
        assert!(over.is_empty(), "{over:?}");
    }
}
