//! `Error::is_strict_only`: true exactly where a strict decode refuses what a
//! decode with `strict` off lists on its report and reads past, and the
//! message then ends with a hint that says so.
//!
//! Each place that refuses only because `strict` is on has a test here: the
//! strict decode refuses with the mark and the hint, and the decode with
//! `strict` off returns the image with the report entry for that place. The
//! inputs are built here (`support/synth.rs`) or cut from committed
//! fixtures; nothing new is committed.
//!
//! The sweep decodes every file under `tests/fixtures` and `fuzz/seeds`, and
//! every prefix of a few of them, and holds each strict error to the decode
//! with `strict` off: a strict-only error decodes there, and any other strict
//! error fails there too. A decode with `strict` off reads on past a
//! strict-only fault, so it may meet a fault the strict decode never reached: a
//! limit, or another fault in the few files [`SECOND_FAULT`] names. It must
//! never give a strict-only error. A strict decode reads the tile-parts before
//! it decodes any, and stops reading at the first strict-only fault, so that
//! other fault can lie anywhere in the data or later in the chain of
//! tile-parts, or be a per-tile option error; the last tests here pin one of
//! each.

#[path = "support/skip.rs"]
mod skip;
#[path = "support/synth.rs"]
mod synth;

use std::path::{Path, PathBuf};

use rust_j2k::{
    DecodeOptions, Error, Image, IncrementalDecoder, Refined, ReportEntry, Waiting, decode_with,
    read_header_with,
};
use synth::{cod_body, qcd_none_body, seg, siz_body, sot, tile_part};

/// The end of the message of every strict-only error.
const HINT: &str = "; with `strict` off this is not refused";

fn strict() -> DecodeOptions {
    DecodeOptions::default()
}

fn lenient() -> DecodeOptions {
    DecodeOptions::default().with_strict(false)
}

fn fixture(rel: &str) -> Vec<u8> {
    synth::read_file(synth::fixtures(rel))
}

/// The main header of two 8x8 tiles side by side, one 8-bit component, one
/// layer, no decomposition levels: one packet a tile.
fn main_header() -> Vec<u8> {
    [
        vec![0xFF, 0x4F],
        seg(0xFF51, &siz_body([16, 8, 0, 0, 8, 8, 0, 0], &[[7, 1, 1]])),
        seg(0xFF52, &cod_body(1, 0, 4, 0)),
        seg(0xFF5C, &qcd_none_body(2, &[8])),
    ]
    .concat()
}

/// [`main_header`], then `parts`, each a tile-part's bytes, then `EOC`.
fn codestream(parts: &[Vec<u8>]) -> Vec<u8> {
    [main_header(), parts.concat(), vec![0xFF, 0xD9]].concat()
}

/// A tile-part of tile `tile`, part `part` of `count`, holding one empty
/// packet.
fn empty_part(tile: u16, part: u8, count: u8) -> Vec<u8> {
    tile_part(tile, part, count, &[], &[0])
}

/// Both tiles, each a tile-part with an empty packet: a valid codestream.
fn whole() -> Vec<u8> {
    codestream(&[empty_part(0, 0, 1), empty_part(1, 0, 1)])
}

/// Where the `SOT` of each tile-part of `bytes` starts.
fn sot_offsets(bytes: &[u8]) -> Vec<usize> {
    bytes
        .windows(4)
        .enumerate()
        .filter(|(_, w)| *w == [0xFF, 0x90, 0, 10])
        .map(|(at, _)| at)
        .collect()
}

/// `bytes`, a codestream of one tile-part, with that tile-part's `Psot` set
/// to 0, so that it runs to the end of the input and a cut ends its data.
fn psot_zero(mut bytes: Vec<u8>) -> Vec<u8> {
    let [at] = sot_offsets(&bytes)[..] else {
        panic!("one tile-part")
    };
    bytes[at + 6..at + 10].fill(0);
    bytes
}

/// The shortest prefix of `bytes` that a strict decode refuses with
/// `message`.
fn first_prefix_refused_with(bytes: &[u8], message: &str) -> Vec<u8> {
    (0..=bytes.len())
        .map(|len| &bytes[..len])
        .find(|prefix| {
            decode_with(prefix, &strict()).is_err_and(|error| error.message() == message)
        })
        .unwrap_or_else(|| panic!("no prefix is refused with {message:?}"))
        .to_vec()
}

/// One place that only strict mode refuses at: its input, the message
/// before the hint, and what the report with `strict` off must hold.
struct Site {
    name: &'static str,
    bytes: Vec<u8>,
    message: String,
    entry: fn(&ReportEntry) -> bool,
}

/// The strict decode refuses `site` with the mark and the hint, the header
/// read with `strict` on gives the same error or the header, and the decode
/// with `strict` off returns the image with the report entry. An
/// `IncrementalDecoder` agrees: `finish` under strict options gives the
/// strict error, and `refine`, which decodes with `strict` off, gives an
/// image or an error that is not strict-only.
fn check(site: &Site) {
    let name = site.name;
    let refused = decode_with(&site.bytes, &strict()).map(|_| ());
    let error = refused.as_ref().expect_err(name);
    assert!(matches!(error, Error::Codestream(_)), "{name}: {error:?}");
    assert!(error.is_strict_only(), "{name}: {error:?}");
    assert_eq!(error.message(), format!("{}{HINT}", site.message), "{name}");
    match read_header_with(&site.bytes, &strict()) {
        Ok(_) => {}
        Err(header) => assert_eq!(format!("{header:?}"), format!("{error:?}"), "{name}"),
    }

    let image = decode_with(&site.bytes, &lenient()).unwrap_or_else(|e| panic!("{name}: {e:?}"));
    assert!(
        image.report.entries.iter().any(site.entry),
        "{name}: {:?}",
        image.report.entries
    );

    let mut decoder = IncrementalDecoder::new(strict()).unwrap();
    decoder.feed(&site.bytes);
    let finished = decoder.finish().map(|_| ());
    assert_eq!(format!("{finished:?}"), format!("{refused:?}"), "{name}");
    let refined = decoder.refine();
    assert_not_strict_only(name, &refined);
}

/// `refined`, a refine's result, holds no strict-only error.
fn assert_not_strict_only(name: &str, refined: &Result<Refined, Error>) {
    match refined {
        Err(error) | Ok(Refined::Waiting(Waiting::Held { error, .. })) => {
            assert!(!error.is_strict_only(), "{name}: {error:?}")
        }
        _ => {}
    }
}

/// Input that ends inside a later tile-part's `SOT` segment.
#[test]
fn a_cut_sot() {
    let bytes = whole();
    let second = sot_offsets(&bytes)[1];
    check(&Site {
        name: "a cut SOT",
        bytes: bytes[..second + 6].to_vec(),
        message: "truncated marker segment".into(),
        entry: |e| matches!(e, ReportEntry::MissingEoc { .. }),
    });
}

/// A tile-part past the count its tile states. Tile 0 is the first tile
/// with all its parts, and no later part of it follows, so the `TPsot ==
/// TNsot` correction does not apply.
#[test]
fn a_tile_part_past_the_stated_count() {
    check(&Site {
        name: "a tile-part past the count",
        bytes: codestream(&[
            empty_part(0, 0, 1),
            empty_part(1, 0, 1),
            tile_part(1, 1, 1, &[], &[]),
        ]),
        message: "tile 1 tile-part 1 of a declared 1 tile-part".into(),
        entry: |e| {
            matches!(
                e,
                ReportEntry::TilePartCountMismatch {
                    tile: 1,
                    declared: 1,
                    found: 2,
                    ..
                }
            )
        },
    });
}

/// Input that ends inside a tile-part's header, in a `COM` segment.
#[test]
fn a_tile_part_header_cut() {
    let com = seg(0xFF64, &[0, 1, b'a', b'b', b'c', b'd']);
    let bytes = codestream(&[empty_part(0, 0, 1), tile_part(1, 0, 1, &com, &[0])]);
    let second = sot_offsets(&bytes)[1];
    check(&Site {
        name: "a tile-part header cut",
        bytes: bytes[..second + 12 + 5].to_vec(),
        message: "truncated marker segment".into(),
        entry: |e| {
            matches!(
                e,
                ReportEntry::TruncatedTilePart {
                    tile: 1,
                    header_cut: true,
                    ..
                }
            )
        },
    });
}

/// A last tile-part of `Psot` 0 with fewer than two bytes after its header.
#[test]
fn a_psot_zero_tile_part_without_room_for_eoc() {
    let last = [sot(1, 0, 0, 1), vec![0xFF, 0x93, 0]].concat();
    let bytes = [main_header(), empty_part(0, 0, 1), last].concat();
    check(&Site {
        name: "Psot 0 without room for EOC",
        bytes,
        message: "tile 1 tile-part 0 has `Psot` 0 and fewer than two bytes after its header".into(),
        entry: |e| matches!(e, ReportEntry::MissingPackets { tile: 1, .. }),
    });
}

/// A tile-part whose `Psot` runs past the end of the input.
#[test]
fn a_psot_past_the_end() {
    let bytes = whole();
    check(&Site {
        name: "Psot past the end",
        bytes: bytes[..bytes.len() - 3].to_vec(),
        message: "tile 1 tile-part 0 declares `Psot` 15, but only 14 bytes are left in the \
                  codestream"
            .into(),
        entry: |e| {
            matches!(
                e,
                ReportEntry::TruncatedTilePart {
                    tile: 1,
                    declared: Some(15),
                    present: 14,
                    header_cut: false,
                    ..
                }
            )
        },
    });
}

/// Input that ends after a tile-part, without `EOC`.
#[test]
fn a_missing_eoc() {
    let bytes = whole();
    check(&Site {
        name: "a missing EOC",
        bytes: bytes[..bytes.len() - 2].to_vec(),
        message: "missing `EOC` after the tile-part".into(),
        entry: |e| matches!(e, ReportEntry::MissingEoc { .. }),
    });
}

/// A tile that holds a sample and has no tile-part.
#[test]
fn a_missing_tile() {
    check(&Site {
        name: "a missing tile",
        bytes: codestream(&[empty_part(0, 0, 1)]),
        message: "the codestream carries no tile-part for tile 1".into(),
        entry: |e| matches!(e, ReportEntry::MissingTiles { tiles, .. } if *tiles == (1..2)),
    });
}

/// A tile that carries fewer tile-parts than its `SOT`s state.
#[test]
fn a_tile_part_count_short() {
    check(&Site {
        name: "a tile-part count short",
        bytes: codestream(&[empty_part(0, 0, 2), empty_part(1, 0, 1)]),
        message: "tile 0 declares 2 tile-parts but carries 1".into(),
        entry: |e| {
            matches!(
                e,
                ReportEntry::TilePartCountMismatch {
                    tile: 0,
                    declared: 2,
                    found: 1,
                    corrected: false,
                    ..
                }
            )
        },
    });
}

/// `POC` volumes that leave packets out (`poc_coverage/README.md`).
#[test]
fn packets_the_poc_volumes_leave_out() {
    check(&Site {
        name: "POC gap",
        bytes: fixture("poc_coverage/poc_res_missing.j2k"),
        message: "the `POC` volumes of tile 0 leave out its packets of component 0, resolution \
                  1, from layer 0 of 1"
            .into(),
        entry: |e| matches!(e, ReportEntry::MissingPackets { tile: 0, .. }),
    });
}

/// The places in the packet walk, each found on the prefixes of a
/// committed one-tile codestream whose `Psot` is set to 0, so that the
/// input's end is where its data ends.
#[test]
fn the_data_ending_inside_the_packets() {
    let latlon = psot_zero(fixture("jpeg2000_regular_latlon.j2k"));
    let sop = psot_zero(fixture("delimiters_sop_lossless.j2k"));
    let sop_eph = psot_zero(fixture("delimiters_sop_eph_lossless.j2k"));
    for (name, bytes, message) in [
        (
            "no packet header left",
            &latlon,
            "the data of tile 0 ends before the last packet",
        ),
        (
            "a packet header past the data",
            &latlon,
            "code-block `Lblock` grows past the limit of 24",
        ),
        (
            "a packet body past the data",
            &latlon,
            "a packet body segment overruns the data of tile 0",
        ),
        ("a cut SOP", &sop, "truncated `SOP` marker segment"),
        (
            "a cut EPH",
            &sop_eph,
            "`COD` signals `EPH` but the packet header is not followed by one",
        ),
    ] {
        let message = format!("{message}{HINT}");
        check(&Site {
            name,
            bytes: first_prefix_refused_with(bytes, &message),
            message: message.strip_suffix(HINT).unwrap().to_owned(),
            entry: |e| matches!(e, ReportEntry::MissingPackets { tile: 0, .. }),
        });
    }
}

/// `ppt_whole.j2k` (`packed_overrun/`): one tile, one packet, its header in
/// a `PPT` segment of `00 C4 FF 00` (`Zppt` and a header of three bytes).
fn ppt_whole() -> (Vec<u8>, usize, usize) {
    let bytes = fixture("packed_overrun/ppt_whole.j2k");
    let [sot] = sot_offsets(&bytes)[..] else {
        panic!("one tile-part")
    };
    let ppt = bytes
        .windows(2)
        .position(|w| w == [0xFF, 0x61])
        .expect("a PPT");
    assert_eq!(&bytes[ppt..ppt + 8], [0xFF, 0x61, 0, 6, 0, 0xC4, 0xFF, 0]);
    (bytes, sot, ppt)
}

/// Bytes left in the packed packet headers after the last packet: a byte
/// added to the `PPT`, its `Lppt` and the `Psot`.
#[test]
fn packed_header_bytes_left_over() {
    let (bytes, sot, ppt) = ppt_whole();
    let mut longer = [&bytes[..ppt + 8], &[0], &bytes[ppt + 8..]].concat();
    longer[ppt + 3] += 1;
    longer[sot + 9] += 1;
    check(&Site {
        name: "packed header bytes left over",
        bytes: longer,
        message: "tile 0 has 1 byte of packed packet headers left after the last packet".into(),
        entry: |e| {
            matches!(
                e,
                ReportEntry::LeftoverBytes {
                    tile: 0,
                    bytes: 1,
                    in_packed_headers: true,
                    ..
                }
            )
        },
    });
}

/// Packed packet headers that end before the last packet: `ppt_whole.j2k`
/// with two layers in its `COD`, where its `PPT` holds the header of the
/// first packet only.
#[test]
fn packed_headers_ending_before_the_last_packet() {
    let (mut bytes, _, _) = ppt_whole();
    let cod = bytes
        .windows(2)
        .position(|w| w == [0xFF, 0x52])
        .expect("a COD");
    // `Lcod`, `Scod`, the progression order, then the layers.
    assert_eq!(&bytes[cod + 6..cod + 8], [0, 1]);
    bytes[cod + 7] = 2;
    check(&Site {
        name: "packed headers ending",
        bytes,
        message: "the packed packet headers of tile 0 end before the last packet".into(),
        entry: |e| matches!(e, ReportEntry::MissingPackets { tile: 0, .. }),
    });
}

/// Bytes left after a tile's last packet (`empty_tile_component/README.md`).
#[test]
fn tile_data_left_over() {
    check(&Site {
        name: "tile data left over",
        bytes: fixture("empty_tile_component/probe_2pkt.j2k"),
        message: "tile 1 has 1 byte left after the last packet".into(),
        entry: |e| {
            matches!(
                e,
                ReportEntry::LeftoverBytes {
                    tile: 1,
                    bytes: 1,
                    in_packed_headers: false,
                    ..
                }
            )
        },
    });
}

/// The header read gives a strict-only error where it walks the tile-parts:
/// a tile over the precinct cap whose `SOT` the input ends inside
/// (`header/rescue_cut_sot.j2k`). With `strict` off the header reads and
/// the file decodes.
#[test]
fn the_header_read_marks_its_strict_only_error() {
    let bytes = fixture("header/rescue_cut_sot.j2k");
    let header = read_header_with(&bytes, &strict()).unwrap_err();
    assert!(header.is_strict_only(), "{header:?}");
    assert_eq!(header.message(), format!("truncated marker segment{HINT}"));
    let decoded = decode_with(&bytes, &strict()).map(|_| ()).unwrap_err();
    assert_eq!(format!("{header:?}"), format!("{decoded:?}"));
    read_header_with(&bytes, &lenient()).expect("the header reads with `strict` off");
    decode_with(&bytes, &lenient()).expect("the file decodes with `strict` off");
}

/// An `IncrementalDecoder` fed a cut file a byte at a time: no `refine`
/// gives a strict-only error, as each decodes with `strict` off, and
/// `finish` under strict options gives the strict decode's error, marked.
#[test]
fn the_incremental_decoder_marks_only_what_finish_gives() {
    let bytes = whole();
    let cut = &bytes[..bytes.len() - 3];
    let mut decoder = IncrementalDecoder::new(strict()).unwrap();
    for byte in cut {
        decoder.feed(std::slice::from_ref(byte));
        let refined = decoder.refine();
        assert_not_strict_only("byte by byte", &refined);
    }
    let finished = decoder.finish().map(|_| ()).unwrap_err();
    assert!(finished.is_strict_only(), "{finished:?}");
    let decoded = decode_with(cut, &strict()).map(|_| ()).unwrap_err();
    assert_eq!(format!("{finished:?}"), format!("{decoded:?}"));
}

/// Errors a decode with `strict` off gives too are not strict-only: input
/// that is not JPEG 2000, an empty input, a reserved field and a limit.
#[test]
fn other_errors_are_not_strict_only() {
    let mut reserved = whole();
    let cod = reserved.windows(2).position(|w| w == [0xFF, 0x52]).unwrap();
    // `SPcod`'s code-block style: the mixed-mode bit without the HT bit.
    reserved[cod + 12] = 0x80;
    let cases: [(&str, &[u8]); 4] = [
        ("not JPEG 2000", b"hello"),
        ("empty", b""),
        ("reserved style bit", &reserved),
        ("main header cut", &whole()[..20]),
    ];
    for (name, bytes) in cases {
        for options in [strict(), lenient()] {
            let error = decode_with(bytes, &options).map(|_| ()).unwrap_err();
            assert!(!error.is_strict_only(), "{name}: {error:?}");
            assert!(!error.message().ends_with(HINT), "{name}: {error:?}");
        }
    }
    let at_most = strict().with_sample_limit(rust_j2k::SampleLimit::AtMost(1));
    let limit = decode_with(&whole(), &at_most).map(|_| ()).unwrap_err();
    assert!(matches!(limit, Error::Limit(_)), "{limit:?}");
    assert!(!limit.is_strict_only());
}

// --- The sweep ------------------------------------------------------------

/// Files that hold a strict-only fault and, past it, another fault that is
/// not strict-only, which the strict decode stopped before and a decode
/// with `strict` off meets. Each is named by the end of its path, so the
/// copy of a fixture in `fuzz/seeds` matches too.
const SECOND_FAULT: &[(&str, &str)] = &[
    (
        "strict_off_tnsot_then_chain",
        "a tile-part past its count, then a broken tile-part chain",
    ),
    (
        "s_three_or_hole",
        "a tile-part count short, then an `SOP` of the wrong length in the data",
    ),
    (
        "opj_encoder_bugs/tp_over255.j2k",
        "a tile-part past its count, then a tile-part index that wraps at 256",
    ),
];

/// Whether `name` is one of [`SECOND_FAULT`].
fn second_fault(name: &str) -> bool {
    SECOND_FAULT
        .iter()
        .any(|(end, _)| name.ends_with(end) || name.ends_with(&format!("{end}.j2k")))
}

/// What the sweep found wrong with one input, or `None`.
///
/// A strict-only error must give way to an image with `strict` off, or to
/// another fault the strict decode did not reach: a limit, which the decode
/// with `strict` off can meet as it reads on, or for a [`SECOND_FAULT`]
/// file a fault of another kind. Either way that error is not strict-only
/// and is not the strict error less its hint. Any other strict error fails
/// with `strict` off too.
fn sweep_one(name: &str, bytes: &[u8]) -> Option<String> {
    let Err(error) = decode_with(bytes, &strict()) else {
        return None;
    };
    let lenient = decode_with(bytes, &lenient()).map(|_: Image| ());
    if let Err(other) = &lenient {
        if other.is_strict_only() {
            return Some(format!("strict off gave a strict-only error: {other:?}"));
        }
    }
    if error.message().ends_with(HINT) != error.is_strict_only() {
        return Some(format!("the hint and the mark disagree: {error:?}"));
    }
    match (error.is_strict_only(), lenient) {
        (true, Err(other)) => {
            let reached = matches!(other, Error::Limit(_)) || second_fault(name);
            let same = error.message().strip_suffix(HINT) == Some(other.message());
            (!reached || same)
                .then(|| format!("strict-only {error:?}, but strict off gives {other:?}"))
        }
        (false, Ok(())) => Some(format!(
            "{error:?} is not strict-only, but strict off decodes"
        )),
        _ => None,
    }
}

/// Every file under `dir`, recursively, with its path from `root`.
fn files_under(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|entry| entry.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            files_under(root, &path, out);
        } else {
            let rel = path.strip_prefix(root).unwrap().display().to_string();
            out.push((rel.replace('\\', "/"), path));
        }
    }
}

/// Run `check` on each of `inputs` over a few threads, and gather what it
/// found, named.
fn sweep(inputs: Vec<(String, Vec<u8>)>) -> Vec<String> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
    let chunk = inputs.len().div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        let handles: Vec<_> = inputs
            .chunks(chunk)
            .map(|inputs| {
                scope.spawn(move || {
                    inputs
                        .iter()
                        .filter_map(|(name, bytes)| {
                            sweep_one(name, bytes).map(|found| format!("{name}: {found}"))
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| handle.join().unwrap())
            .collect()
    })
}

/// The [`SECOND_FAULT`] fixtures give a strict-only error with `strict` on
/// and another error, not strict-only, with it off.
#[test]
fn the_second_fault_files_fail_on_the_other_fault() {
    for rel in [
        "header/strict_off_tnsot_then_chain.j2k",
        "header/s_three_or_hole.j2k",
        "opj_encoder_bugs/tp_over255.j2k",
    ] {
        assert!(second_fault(rel), "{rel}");
        let bytes = fixture(rel);
        let first = decode_with(&bytes, &strict()).map(|_| ()).unwrap_err();
        assert!(first.is_strict_only(), "{rel}: {first:?}");
        let second = decode_with(&bytes, &lenient()).map(|_| ()).unwrap_err();
        assert!(!second.is_strict_only(), "{rel}: {second:?}");
        assert!(!matches!(second, Error::Limit(_)), "{rel}: {second:?}");
    }
}

/// Every file under `tests/fixtures` and `fuzz/seeds`. The conformance,
/// `jp2_real`, `openjph` and `bench` files are left out of the published
/// package, and `fuzz/` is not in it either, so the package sweeps the
/// rest.
#[test]
fn every_fixture_and_seed() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixtures = root.join("tests/fixtures");
    let mut files = Vec::new();
    files_under(&fixtures, &fixtures, &mut files);
    let packaged = skip::is_excluded_path("conformance/");
    if !packaged {
        for dir in skip::EXCLUDED_DIRS {
            assert!(
                files.iter().any(|(rel, _)| rel.starts_with(dir)),
                "no fixture under {dir}"
            );
        }
    }
    let seeds = root.join("fuzz/seeds");
    if seeds.is_dir() {
        let mut seed_files = Vec::new();
        files_under(root, &seeds, &mut seed_files);
        assert!(!seed_files.is_empty());
        files.extend(seed_files);
    } else {
        assert!(
            skip::excluded_named("the fuzz seed half of every_fixture_and_seed"),
            "fuzz/seeds is missing"
        );
    }
    let swept = files.len();
    let inputs = files
        .into_iter()
        .map(|(rel, path)| (rel, synth::read_file(path)))
        .collect();
    let found = sweep(inputs);
    assert!(found.is_empty(), "{}", found.join("\n"));
    assert!(swept > 200, "swept only {swept} files");
}

/// Every prefix of a few files, raw and in a JP2 file, and with `Psot` 0 so
/// that a cut ends inside the packets: each cut that a strict decode
/// refuses is held to the decode with `strict` off.
#[test]
fn every_prefix_of_a_few_files() {
    let mut whole_files = vec![
        (
            "jpeg2000_regular_latlon.j2k",
            fixture("jpeg2000_regular_latlon.j2k"),
        ),
        (
            "tiles_multipart_lossless.j2k",
            fixture("tiles_multipart_lossless.j2k"),
        ),
        ("partial/tiles.j2k", fixture("partial/tiles.j2k")),
        (
            "delimiters_sop_eph_lossless.j2k",
            fixture("delimiters_sop_eph_lossless.j2k"),
        ),
        (
            "poc_coverage/poc_res_missing.j2k",
            fixture("poc_coverage/poc_res_missing.j2k"),
        ),
        (
            "packed_overrun/ppm_whole.j2k",
            fixture("packed_overrun/ppm_whole.j2k"),
        ),
        (
            "packed_overrun/ppt_whole.j2k",
            fixture("packed_overrun/ppt_whole.j2k"),
        ),
        ("jp2_cdef_rgba.jp2", fixture("jp2_cdef_rgba.jp2")),
        ("the two-tile codestream", whole()),
    ];
    for name in [
        "jpeg2000_regular_latlon.j2k",
        "delimiters_sop_lossless.j2k",
        "delimiters_sop_eph_lossless.j2k",
        "multilayer_lossless.j2k",
        "packed_overrun/ppm_whole.j2k",
        "packed_overrun/ppt_whole.j2k",
    ] {
        whole_files.push((name, psot_zero(fixture(name))));
    }
    let mut inputs = Vec::new();
    for (name, bytes) in &whole_files {
        for len in 0..=bytes.len() {
            inputs.push((format!("{name}[..{len}]"), bytes[..len].to_vec()));
        }
    }
    let found = sweep(inputs);
    assert!(found.is_empty(), "{}", found.join("\n"));
}

/// A strict decode reads every tile-part before it decodes any, so the
/// retry with `strict` off can fail on damage before the strict-only fault:
/// `incremental/segsym_tiles_flipped.j2k` cut to 4140 bytes ends without
/// `EOC`, and an earlier tile has a wrong segmentation symbol.
#[test]
fn a_retry_can_fail_on_damage_before_the_strict_only_fault() {
    let bytes = fixture("incremental/segsym_tiles_flipped.j2k");
    let cut = &bytes[..4140];
    let strict_error = decode_with(cut, &strict()).map(|_| ()).unwrap_err();
    assert!(strict_error.is_strict_only(), "{strict_error:?}");
    assert_eq!(
        strict_error.message(),
        format!("missing `EOC` after the tile-part{HINT}")
    );
    let lenient_error = decode_with(cut, &lenient()).map(|_| ()).unwrap_err();
    assert!(
        matches!(&lenient_error, Error::Codestream(d) if d.message().contains("segmentation symbol")),
        "{lenient_error:?}"
    );
    assert!(!lenient_error.is_strict_only());
}

/// The retry can fail on a fault later in the chain of tile-parts, which the
/// strict walk stops before: `header/strict_off_tnsot_then_chain.j2k` is
/// refused with `strict` on for a tile-part past its `TNsot`, and with it off
/// for the `00 00` where the `EOC` should be.
#[test]
fn a_retry_can_fail_on_a_later_fault_in_the_tile_part_chain() {
    let bytes = fixture("header/strict_off_tnsot_then_chain.j2k");
    let strict_error = decode_with(&bytes, &strict()).map(|_| ()).unwrap_err();
    assert!(strict_error.is_strict_only(), "{strict_error:?}");
    assert!(
        matches!(&strict_error, Error::Codestream(d)
            if d.message() == format!("tile 0 tile-part 1 of a declared 1 tile-part{HINT}")),
        "{strict_error:?}"
    );
    let lenient_error = decode_with(&bytes, &lenient()).map(|_| ()).unwrap_err();
    assert!(
        matches!(&lenient_error, Error::Codestream(d)
            if d.message() == "expected `SOT` or `EOC` after a tile-part, found 0x0000"),
        "{lenient_error:?}"
    );
    assert!(!lenient_error.is_strict_only());
}

/// The retry can fail on a per-tile option error: at reduction 1,
/// `header/later_missing_over_cap.j2k` is refused with `strict` on for a
/// tile with no tile-part, and with it off for tile 0, whose levels the
/// reduction leaves no resolution of.
#[test]
fn a_retry_can_fail_on_a_reduction_past_a_tile_s_levels() {
    let bytes = fixture("header/later_missing_over_cap.j2k");
    let reduced = strict().with_resolution_reduction(1);
    let strict_error = decode_with(&bytes, &reduced).map(|_| ()).unwrap_err();
    assert!(strict_error.is_strict_only(), "{strict_error:?}");
    assert!(
        strict_error
            .message()
            .starts_with("the codestream carries no tile-part for tile "),
        "{strict_error:?}"
    );
    let lenient_error = decode_with(&bytes, &reduced.with_strict(false))
        .map(|_| ())
        .unwrap_err();
    assert!(
        matches!(&lenient_error, Error::InvalidOptions(d)
            if d.message().starts_with("resolution reduction 1 leaves no resolution of component 0 in tile 0: ")),
        "{lenient_error:?}"
    );
    assert!(!lenient_error.is_strict_only());
}

/// Under a resolution reduction, a strict refusal can be strict-only while
/// the decode with `strict` off reports no missing data: the damaged packets
/// lie only in resolutions the reduction drops.
#[test]
fn a_strict_only_refusal_can_cost_the_reduced_image_nothing() {
    let bytes = fixture("psot0/single_psot0_no_eoc.j2k");
    let reduced = strict().with_resolution_reduction(1);
    let error = decode_with(&bytes, &reduced).map(|_| ()).unwrap_err();
    assert!(error.is_strict_only(), "{error:?}");
    assert_eq!(
        error.to_string(),
        "codestream: a packet body segment overruns the data of tile 0; with `strict` off this is not refused"
    );
    let image = decode_with(&bytes, &reduced.with_strict(false)).unwrap();
    assert_eq!(image.report.complete_reduction, Some(1));
    assert!(image.report.entries.is_empty(), "{:?}", image.report);
}
