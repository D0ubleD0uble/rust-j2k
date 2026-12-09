//! Real-world JP2 files from GDAL's test data (`tests/fixtures/jp2_real/`,
//! provenance in its README): Kakadu, ECW SDK and OpenJPEG output with the box
//! layouts those encoders write.
//!
//! Each of the eight files that decode is checked against `opj_decompress`
//! 2.5.0's decode of the `.jp2`, committed as one PGX per channel under
//! `references/`. A file without channel definitions must also equal
//! `decode` of its first `jp2c` box's contents, extracted here by a separate,
//! deliberately simple box walk, and a file with a `cdef` box has its channel
//! labels checked against that box. The ninth file's codestream is itself
//! broken, and it is rejected with the same error as the raw codestream.
//!
//! Every file's header, including the broken one's, must also match its record
//! in `metadata.json` (written by the box walker) through `read_header`, and
//! through `decode` for each file that decodes.

mod support;
use support::synth;

use std::collections::BTreeMap;
use std::path::PathBuf;

use rust_j2k::{Association, ChannelDefinition, ChannelType, Error, decode, read_header};
use serde::Deserialize;
use support::Jp2Snapshot;
use support::jp2::sha256_hex;
use support::pgx::parse_pgx;

/// What a fixture must do.
enum Outcome {
    /// Decode equal to its extracted codestream, and bit-exactly equal to the
    /// committed OpenJPEG references `references/<stem>_<k>.pgx`, one per
    /// component.
    Decodes { components: usize },
    /// Decode to the committed OpenJPEG references
    /// `references/<stem>_<k>.pgx`, every sample within `max_abs` of them,
    /// with these channel labels (the file's `cdef` entries, in output order).
    Reference {
        channels: &'static [ChannelDefinition],
        max_abs: i32,
    },
    /// Be rejected with the same `Codestream` error as its extracted
    /// codestream, whose message holds this text.
    BrokenCodestream(&'static str),
}

/// Every vendored file, its SHA-256 (the README records the same), and its
/// outcome.
const FIXTURES: &[(&str, &str, Outcome)] = &[
    (
        "3_13bit_and_1bit.jp2",
        "f67d0b8fa68634659a74e0c7e1768348ed64b588e835bb8efbf6f8308acc72f7",
        // cdef (0,0,1) (1,0,2) (2,0,3) (3,1,0): 13-bit color, 1-bit opacity.
        Outcome::Reference {
            channels: RGBA,
            max_abs: 0,
        },
    ),
    (
        "byte.jp2",
        "ef330c025133f062b4cca8c8171f8aef4f245be975c5e534dc9ce463689c3aa0",
        Outcome::Decodes { components: 1 },
    ),
    (
        "byte_tlm_plt.jp2",
        "c2bccd9839cd4cb24ac6bc84fd888d707bbf1d873af07616fa020e05ab491a49",
        Outcome::Decodes { components: 1 },
    ),
    (
        "byte_with_xmp.jp2",
        "cda36211b536322d28b96f17123ee2154e14826b69533e44ade7242906cc0b7d",
        // cdef (0,0,1): one gray channel.
        Outcome::Reference {
            channels: &[COLOR_1],
            max_abs: 0,
        },
    ),
    (
        "int16.jp2",
        "62fef13b5f49de6302a86fe1f18663626c0b7e5f2470893d32136bc16af690e3",
        Outcome::Decodes { components: 1 },
    ),
    (
        "rgb16_ecwsdk.jp2",
        "86cf3c0a005b640e1cc9bd8dcf9f5955897b6576551383fc89f9d18adf32a507",
        // The last tile-part has Psot = 0 and the codestream has no EOC, so
        // the last two data bytes are taken for one. OpenJPEG 2.5.0 reads its
        // header but fails to decode the tile ("segment too long"), so neither
        // decoder decodes it. Its `cdef` (every type unspecified) is checked
        // by `the_ecw_unspecified_cdef_is_read` below.
        Outcome::BrokenCodestream("overruns the data of tile"),
    ),
    (
        "rgbwcmyk01_YeGeo_kakadu.jp2",
        "85a6382b972a5f5b39edf70282235663c3be596c430e4d2b208b5570611cbdfe",
        Outcome::Decodes { components: 3 },
    ),
    (
        "small_200ppcm.jp2",
        "27a1cc037485e8e575ee57cf0f85e66146d9bc88420d49afcd874c5db6839838",
        Outcome::Decodes { components: 3 },
    ),
    (
        "stefan_full_rgba.jp2",
        "53ecd23500a0f7921f8af6ef39b101a776503a797462ed10dcde77790b0916d5",
        // cdef (0,0,1) (1,0,2) (2,0,3) (3,1,0), written by opj_compress. The
        // codestream is 9/7: 10 of its 97200 samples differ from OpenJPEG's by
        // 1, from OpenJPEG's `two_invK` in place of the exact 2/K
        // (docs/openjpeg-departures.md).
        Outcome::Reference {
            channels: RGBA,
            max_abs: 1,
        },
    ),
];

const COLOR_1: ChannelDefinition = color(1);
const RGBA: &[ChannelDefinition] = &[
    color(1),
    color(2),
    color(3),
    ChannelDefinition {
        kind: ChannelType::Opacity,
        association: Association::WholeImage,
    },
];

const fn color(n: u16) -> ChannelDefinition {
    ChannelDefinition {
        kind: ChannelType::Color,
        association: Association::Color(n),
    }
}

fn dir() -> PathBuf {
    synth::fixtures("jp2_real")
}

/// `metadata.json`: the recorded metadata of each file.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Metadata {
    #[serde(rename = "_comment")]
    _comment: String,
    files: BTreeMap<String, Jp2Snapshot>,
}

fn metadata() -> Metadata {
    let text = std::fs::read_to_string(dir().join("metadata.json")).expect("read metadata.json");
    serde_json::from_str(&text).expect("parse metadata.json")
}

/// The contents of the first top-level `jp2c` box. Test-side and minimal on
/// purpose: these files are known-good, so any surprise is a panic here.
fn first_jp2c(bytes: &[u8]) -> &[u8] {
    let mut at = 0;
    while at < bytes.len() {
        let lbox = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        let kind = &bytes[at + 4..at + 8];
        let (header, length) = match lbox {
            0 => (8, bytes.len() - at),
            1 => (
                16,
                u64::from_be_bytes(bytes[at + 8..at + 16].try_into().unwrap()) as usize,
            ),
            n => (8, n),
        };
        if kind == b"jp2c" {
            return &bytes[at + header..at + length];
        }
        at += length;
    }
    panic!("no jp2c box");
}

/// Every component of `file` against `references/<stem>_<k>.pgx`: same
/// geometry, depth and signedness, every sample within `max_abs`.
fn check_references(name: &str, file: &rust_j2k::Image, max_abs: i32) {
    let stem = name.trim_end_matches(".jp2");
    let on_disk = std::fs::read_dir(dir().join("references"))
        .expect("read references")
        .filter_map(|e| e.ok())
        .filter(|e| {
            let file = e.file_name().to_string_lossy().into_owned();
            file.strip_prefix(&format!("{stem}_"))
                .and_then(|rest| rest.strip_suffix(".pgx"))
                .is_some_and(|k| !k.is_empty() && k.bytes().all(|b| b.is_ascii_digit()))
        })
        .count();
    assert_eq!(
        file.components.len(),
        on_disk,
        "{name}: components vs references"
    );
    for (k, got) in file.components.iter().enumerate() {
        let path = dir().join(format!("references/{stem}_{k}.pgx"));
        let raw = std::fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let want = parse_pgx(&raw).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(
            (got.width, got.height, got.bit_depth, got.signed),
            (want.width, want.height, want.bit_depth, want.signed),
            "{name} channel {k}"
        );
        assert_eq!(got.samples.len(), want.samples.len(), "{name} channel {k}");
        let pae = got
            .samples
            .iter()
            .zip(&want.samples)
            .map(|(a, b)| (a - b).abs())
            .max()
            .unwrap_or(0);
        assert!(pae <= max_abs, "{name} channel {k}: PAE {pae} > {max_abs}");
    }
}

#[test]
fn every_fixture_decodes_like_its_oracle() {
    if support::skip::excluded() {
        return;
    }
    let recorded = metadata();
    assert_eq!(
        recorded.files.len(),
        FIXTURES.len(),
        "a record for each file"
    );
    let mut decoded = 0;
    for (name, sha256, outcome) in FIXTURES {
        let bytes = std::fs::read(dir().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(sha256_hex(&bytes), *sha256, "{name}: sha256");
        let want = recorded
            .files
            .get(*name)
            .unwrap_or_else(|| panic!("{name}: no record in metadata.json"));
        let header = read_header(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        let header_jp2 = header.jp2.as_ref().expect("JP2 metadata");
        assert_eq!(&Jp2Snapshot::of(header_jp2), want, "{name}: read_header");
        if let Ok(image) = decode(&bytes) {
            assert_eq!(image.jp2.as_ref(), Some(header_jp2), "{name}: decode");
        }
        match outcome {
            Outcome::Decodes { components } => {
                let file = decode(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
                let raw = decode(first_jp2c(&bytes))
                    .unwrap_or_else(|e| panic!("{name}: raw codestream: {e}"));
                assert_eq!((file.width, file.height), (raw.width, raw.height), "{name}");
                assert_eq!(file.components, raw.components, "{name}");
                assert!(file.jp2.is_some(), "{name}: JP2 metadata");
                assert!(raw.jp2.is_none(), "{name}: raw codestream metadata");
                assert_eq!(file.components.len(), *components, "{name}");
                check_references(name, &file, 0);
                decoded += 1;
            }
            Outcome::Reference { channels, max_abs } => {
                let file = decode(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
                check_references(name, &file, *max_abs);
                let jp2 = file.jp2.expect("JP2 metadata");
                assert_eq!(jp2.channels, *channels, "{name}");
                decoded += 1;
            }
            Outcome::BrokenCodestream(what) => {
                let file = decode(&bytes);
                let raw = decode(first_jp2c(&bytes));
                match &file {
                    Err(Error::Codestream(message)) => {
                        assert!(message.message().contains(what), "{name}: {message:?}")
                    }
                    other => panic!("{name}: expected Codestream({what}), got {other:?}"),
                }
                assert_eq!(
                    format!("{:?}", file.err()),
                    format!("{:?}", raw.err()),
                    "{name}: the same error as the raw codestream"
                );
            }
        }
    }
    assert_eq!(
        decoded, 8,
        "every fixture but the broken codestream decodes"
    );
}

/// The table above covers exactly the files in the directory.
#[test]
fn the_table_lists_every_vendored_file() {
    if support::skip::excluded() {
        return;
    }
    let mut on_disk: Vec<String> = std::fs::read_dir(dir())
        .expect("read jp2_real")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".jp2"))
        .collect();
    on_disk.sort();
    let listed: Vec<&str> = FIXTURES.iter().map(|(name, ..)| *name).collect();
    assert_eq!(on_disk, listed);
}

/// `rgb16_ecwsdk.jp2` does not decode (see above), but its `cdef` box is the
/// ECW SDK's all-unspecified layout: N = 3, each entry `Typ 65535`,
/// `Asoc 65535`. Read here so the fixture's claim stays true; the same layout
/// decodes in `jp2_cdef_unspecified` (`tests/jp2_synthetic.rs`).
#[test]
fn the_ecw_unspecified_cdef_is_read() {
    if support::skip::excluded() {
        return;
    }
    let bytes = std::fs::read(dir().join("rgb16_ecwsdk.jp2")).unwrap();
    let at = bytes.windows(4).position(|w| w == b"cdef").unwrap() + 4;
    let mut want = vec![0, 3];
    for cn in 0..3u8 {
        want.extend_from_slice(&[0, cn, 0xFF, 0xFF, 0xFF, 0xFF]);
    }
    assert_eq!(&bytes[at..at + 20], want.as_slice());
}

/// Every committed reference belongs to a graded fixture, and every graded
/// component has one.
#[test]
fn every_reference_is_used() {
    if support::skip::excluded() {
        return;
    }
    let mut on_disk: Vec<String> = std::fs::read_dir(dir().join("references"))
        .expect("read references")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    on_disk.sort();
    let mut listed: Vec<String> = FIXTURES
        .iter()
        .filter_map(|(name, _, outcome)| match outcome {
            Outcome::Reference { channels, .. } => {
                Some((name.trim_end_matches(".jp2"), channels.len()))
            }
            Outcome::Decodes { components } => Some((name.trim_end_matches(".jp2"), *components)),
            _ => None,
        })
        .flat_map(|(stem, n)| (0..n).map(move |k| format!("{stem}_{k}.pgx")))
        .collect();
    listed.sort();
    assert_eq!(on_disk, listed);
}

/// The GMLJP2 files (ECW SDK and Kakadu output) report their GML, the one
/// `xml ` box under `gml.data` and `gml.root-instance`, through
/// `read_header` and `decode`. `every_fixture_decodes_like_its_oracle`
/// already holds it to the box dump in `metadata.json` (labels, length,
/// SHA-256); here the label path is spelled out and the payload is compared
/// byte for byte with the file at the offset the README's box dump gives.
#[test]
fn the_gmljp2_files_report_their_gml_with_its_label_path() {
    if support::skip::excluded() {
        return;
    }
    // The file, and where its GML `xml ` box's payload starts and how long
    // it is (README, "GMLJP2 and GeoJP2 boxes").
    for (name, at, len) in [
        ("byte_with_xmp.jp2", 164, 1709),
        ("small_200ppcm.jp2", 170, 1756),
    ] {
        let bytes = std::fs::read(dir().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
        let gml = &bytes[at..at + len];
        assert!(gml.starts_with(b"<gml:FeatureCollection"), "{name}");
        let header = read_header(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        let image = decode(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        for jp2 in [header.jp2.unwrap(), image.jp2.unwrap()] {
            let asoc = &jp2.asoc_xml;
            assert_eq!(asoc.left_out, 0, "{name}");
            assert_eq!(asoc.entries.len(), 1, "{name}");
            let entry = &asoc.entries[0];
            let labels: Vec<&[u8]> = entry.labels.iter().map(|l| &l[..]).collect();
            assert_eq!(
                labels,
                [&b"gml.data\0"[..], b"gml.root-instance\0"],
                "{name}"
            );
            assert_eq!(&entry.payload[..], gml, "{name}");
        }
    }
}

/// Every `uuid` box whose identifier the box dump records as GeoJP2's is
/// reported as GeoJP2, and no other: eight of the nine files carry one, and
/// `byte_with_xmp.jp2` also carries an XMP `uuid`, which is not GeoJP2.
#[test]
fn geojp2_uuid_boxes_are_recognized() {
    if support::skip::excluded() {
        return;
    }
    const GEOJP2: &str = "b14bf8bd083d4b43a5ae8cd7d5a6ce03";
    let recorded = metadata();
    let mut geojp2 = 0;
    for (name, want) in &recorded.files {
        let bytes = std::fs::read(dir().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
        let jp2 = read_header(&bytes).unwrap().jp2.unwrap();
        let got: Vec<bool> = jp2.uuid.iter().map(|u| u.is_geojp2()).collect();
        let expected: Vec<bool> = want.uuid.iter().map(|(id, _)| id == GEOJP2).collect();
        assert_eq!(got, expected, "{name}");
        geojp2 += got.iter().filter(|&&g| g).count();
    }
    assert_eq!(geojp2, 8);
    let bytes = std::fs::read(dir().join("byte.jp2")).unwrap();
    let jp2 = read_header(&bytes).unwrap().jp2.unwrap();
    assert!(jp2.uuid[0].is_geojp2());
    assert_eq!(jp2.uuid[0].id, rust_j2k::UuidBox::GEOJP2);
}
