//! The committed seed corpus of the `jp2_boxes` and `incremental_decode` fuzz
//! targets, `fuzz/seeds/<target>/`, and the generator that writes it.
//!
//! The seeds are made here, from the synthetic fixtures under `tests/fixtures`
//! (not the conformance, `jp2_real` or `openjph` files, whose rights differ)
//! and from hostile box shapes built with `tests/support/synth.rs`. The
//! shapes follow `tests/header_box_walk_reuse.rs` and
//! `tests/header_box_fault_kept_alloc.rs`: a `cmap` too short for a palette
//! of 1024 entries, a `colr` of 2 bytes after the codestream, a valid `colr`
//! in `jp2h` and a cut one after the codestream, a `jp2c` with an `XLBox`, with
//! length 0, and a second one, a `bpcc` of the wrong length, a `SIZ` with
//! `Csiz` 0, and 300 `xml ` boxes before the codestream.
//!
//! - `jp2_boxes` takes a variant byte, then the `body`. Each file is one seed
//!   with variant `0x30` (no pinned prefix, the three-component 8-bit
//!   codestream), so `body` is the whole file and the pinned `jp2c` comes
//!   after it, a second one (the `psot0_*` files are left out of it: a `Psot`
//!   of 0 runs the last tile-part into the box the target appends). The
//!   `minimal_form*` seeds, one per `jp2c` form (`0x3C` to `0x3F`), have an
//!   empty body, and the others of those variants put one shape in the pinned `jp2h` (`0x3C`, `0x3D`) or in the boxes
//!   before and after the codestream (`0x3F`).
//! - `incremental_decode` also gets the files of `tests/fixtures/incremental`
//!   of 4096 bytes or less, as they are (they carry their control bytes).
//!   It takes six control bytes, then the file. A file that starts with the
//!   JP2 signature or `SOC` takes all-zero control bytes, so
//!   it is a seed as it is; `set_<name>` is the same behind `40 00 00 00 00
//!   00`, which changes the options between refines. The target runs with
//!   `-max_len=4096`, so a longer file (the palette of 1024 entries) is a
//!   `jp2_boxes` seed only.
//!
//! No seed may share a run of 256 bytes with a file under `conformance`,
//! `jp2_real` or `openjph` (`assert_no_restricted_run`, where those exist),
//! and `LEFT_OUT` names the `tests/fixtures/incremental` files that are not
//! seeds.
//!
//! `committed_seeds_are_what_the_generator_writes` fails when `fuzz/seeds`
//! differs from what is built here. Rewrite them with
//! `cargo test --test fuzz_seed_corpus -- --ignored write_seeds`
//! (set `J2K_FUZZ_SEED_DIR` to write somewhere else). `fuzz/` is not in the
//! package, so the check skips there.

#[path = "support/skip.rs"]
mod skip;
#[path = "support/synth.rs"]
mod synth;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// The longest seed `incremental_decode` keeps: its `-max_len`.
const MAX_LEN: usize = 4096;

/// Largest fixture copied into a seed.
const MAX_FIXTURE: usize = 3072;

/// Fixtures the targets' sample budget (`fuzz/common/budget.rs`) skips, so
/// as seeds they only cost a replay.
const OVER_BUDGET: [&str; 3] = [
    "header_lower_tile_data_long",
    "header_lower_tile_data_short",
    "header_sycc_422_lower_tile_data_fault",
];

/// Files of `tests/fixtures/incremental` that are not seeds, with why.
const LEFT_OUT: [&str; 4] = [
    // Near-copies (3206 of 3211 bytes, 1871 of 1872) of the conformance-only
    // `conformance/ht/codestreams/ds1_ht_06_b11.j2k`.
    "spent_bound_tier1_then_eph.j2k",
    "spent_bound_tier1_then_eph_2.j2k",
    // 4.1 s and 3.7 s a decode, which would use up a run replaying seeds
    // (as the packet-order sweeps do).
    "layers_65535_pass_packet_bound.seed",
    "at_most_work_bound_waits.seed",
];

/// A run of this many bytes in common with a file of a restricted fixture
/// directory fails [`assert_no_restricted_run`]. The longest run a seed has
/// with one of them today, apart from padding, is under that.
const RESTRICTED_RUN: usize = 256;

/// The fixture directories whose files are not ours to copy: conformance-only
/// (`conformance`), unconfirmed (`jp2_real`) or third-party (`openjph`).
const RESTRICTED_DIRS: [&str; 3] = ["conformance", "jp2_real", "openjph"];

/// `jp2_boxes` variant: no pinned prefix, the codestream of three 8-bit
/// components, `jp2c` as a 32-bit `LBox`.
const WHOLE: u8 = 0x30;

/// Seeds by target, then name.
type Seeds = BTreeMap<&'static str, BTreeMap<String, Vec<u8>>>;

fn codestream() -> Vec<u8> {
    synth::read_file(synth::fixtures("multicomponent_lossless.j2k"))
}

/// A JP2 file: the signature, `ftyp`, one `jp2h` of the given children (none
/// for an empty list), the `between` boxes, the `jp2c` box `jp2c` and the
/// `trailing` boxes.
fn file(jp2h: &[Vec<u8>], between: &[Vec<u8>], jp2c: &[u8], trailing: &[Vec<u8>]) -> Vec<u8> {
    let mut out = synth::JP2_SIGNATURE.to_vec();
    out.extend(synth::ftyp_jp2());
    if !jp2h.is_empty() {
        out.extend(synth::bx(b"jp2h", &jp2h.concat()));
    }
    out.extend(between.concat());
    out.extend_from_slice(jp2c);
    out.extend(trailing.concat());
    out
}

/// A palette of 1024 entries of three columns, and a `cmap` too short for
/// it: 4 bytes where 12 are needed.
fn palette_and_short_cmap() -> Vec<Vec<u8>> {
    let mut pclr = 1024u16.to_be_bytes().to_vec();
    pclr.extend([3, 7, 7, 7]);
    pclr.resize(pclr.len() + 3 * 1024, 0);
    vec![synth::bx(b"pclr", &pclr), synth::bx(b"cmap", &[0, 0, 1, 0])]
}

/// The hostile files, by name.
fn hostile() -> Vec<(&'static str, Vec<u8>)> {
    let cs = codestream();
    let jp2c = synth::bx(b"jp2c", &cs);
    let ihdr = synth::ihdr_for(&cs);
    let srgb = synth::bx(b"colr", &synth::colr_enum(16));
    let header = vec![ihdr.clone(), srgb.clone()];
    let xml_after = vec![synth::bx(b"xml ", b"<b/>")];
    // 300 `xml ` boxes with no payload: a long walk before the codestream.
    let many_xml = vec![synth::bx(b"xml ", &[]); 300];

    let short_cmap = [header.clone(), palette_and_short_cmap()].concat();
    // The `jp2c` box with a 64-bit `XLBox`, and with length 0.
    let mut xl = 1u32.to_be_bytes().to_vec();
    xl.extend(b"jp2c");
    xl.extend((16 + cs.len() as u64).to_be_bytes());
    xl.extend(&cs);
    let mut open = 0u32.to_be_bytes().to_vec();
    open.extend(b"jp2c");
    open.extend(&cs);
    // `Csiz` is the two bytes at 40 (`SOC`, `SIZ` marker, `Lsiz`, `Rsiz`,
    // eight `u32` grid fields).
    let mut no_components = cs.clone();
    no_components[40..42].copy_from_slice(&[0, 0]);

    vec![
        ("short_cmap", file(&short_cmap, &[], &jp2c, &[])),
        (
            "colr_2_bytes_after_codestream",
            file(&header, &[], &jp2c, &[synth::bx(b"colr", &[1, 0])]),
        ),
        (
            "colr_meth1_cut_after_codestream",
            file(&header, &[], &jp2c, &[synth::bx(b"colr", &[1, 0, 0, 0])]),
        ),
        (
            "colr_meth2_no_profile_after_codestream",
            file(&header, &[], &jp2c, &[synth::bx(b"colr", &[2, 0, 0])]),
        ),
        ("jp2c_xlbox", file(&header, &[], &xl, &xml_after)),
        ("jp2c_length_0", file(&header, &[], &open, &[])),
        (
            "second_jp2c",
            file(&header, &[], &jp2c, &[jp2c.clone(), xml_after[0].clone()]),
        ),
        (
            "bad_bpcc",
            file(
                &[ihdr.clone(), synth::bx(b"bpcc", &[7, 7])],
                &[],
                &jp2c,
                &[],
            ),
        ),
        (
            "siz_csiz_0",
            file(&header, &[], &synth::bx(b"jp2c", &no_components), &[]),
        ),
        (
            "many_xml_before_codestream",
            file(&header, &many_xml, &jp2c, &[]),
        ),
        ("no_jp2h", file(&[], &many_xml[..40], &jp2c, &xml_after)),
        (
            "icc_then_second_jp2h",
            file(
                &[
                    ihdr.clone(),
                    synth::bx(b"colr", &synth::colr_icc(&[9; 128])),
                    synth::bx(b"jp2h", &[ihdr.clone(), synth::cdef(&[(0, 0, 1)])].concat()),
                ],
                &[],
                &jp2c,
                &xml_after,
            ),
        ),
    ]
}

/// The synthetic fixtures small enough to be a seed: `(name, bytes)`. The
/// name keeps the directory so two files of one name stay apart.
fn fixtures() -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    for dir in ["", "psot0", "header"] {
        let mut paths: Vec<PathBuf> = std::fs::read_dir(synth::fixtures(dir))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| {
                matches!(
                    p.extension().and_then(|e| e.to_str()),
                    Some("jp2") | Some("j2k")
                )
            })
            .collect();
        paths.sort();
        for path in paths {
            let bytes = synth::read_file(&path);
            if bytes.len() > MAX_FIXTURE {
                continue;
            }
            let stem = path.file_stem().unwrap().to_str().unwrap();
            // The packet-order sweeps take 2 to 11 s to decode once, which
            // would use up a run replaying the seeds.
            if stem.contains("t2_sweep") {
                continue;
            }
            // Three files, each its own seed in both targets, that the
            // target's budget refuses: they declare more than it decodes.
            if OVER_BUDGET.contains(&format!("{dir}_{stem}").as_str()) {
                continue;
            }
            let name = if dir.is_empty() {
                stem.to_string()
            } else {
                format!("{dir}_{stem}")
            };
            out.push((name, bytes));
        }
    }
    out
}

/// Add a seed, and fail on a name that is already taken.
fn put(seeds: &mut BTreeMap<String, Vec<u8>>, name: String, bytes: Vec<u8>) {
    assert!(
        seeds.insert(name.clone(), bytes).is_none(),
        "two seeds are named {name}"
    );
}

fn prefixed(control: &[u8], bytes: &[u8]) -> Vec<u8> {
    let mut out = control.to_vec();
    out.extend_from_slice(bytes);
    out
}

/// Every seed, by target and name.
fn seeds() -> Seeds {
    let mut out = Seeds::new();
    let mut jp2_files: Vec<(String, Vec<u8>)> = hostile()
        .into_iter()
        .map(|(n, f)| (format!("hostile_{n}"), f))
        .collect();
    let fixtures = fixtures();
    jp2_files.extend(
        fixtures
            .iter()
            .filter(|(_, b)| b.starts_with(&synth::JP2_SIGNATURE))
            .cloned(),
    );

    let boxes = out.entry("jp2_boxes").or_default();
    for (name, bytes) in &jp2_files {
        // A `Psot` of 0 makes the last tile-part run to the end of the file,
        // so it would swallow the `jp2c` box the target appends.
        if name.starts_with("psot0_") {
            continue;
        }
        put(boxes, name.clone(), prefixed(&[WHOLE], bytes));
    }
    // The variants with the signature, `ftyp` and a matching `ihdr` pinned
    // (`0x3C` to `0x3F`, one per `jp2c` form), and shapes in the boxes the
    // target leaves to `body`.
    for form in 0..4u8 {
        put(boxes, format!("minimal_form{form}"), vec![0x3C | form]);
    }
    let srgb = synth::bx(b"colr", &synth::colr_enum(16));
    put(boxes, "colr_form3".into(), prefixed(&[0x3F], &srgb));
    put(
        boxes,
        "many_xml_form3".into(),
        prefixed(&[0x3F], &synth::bx(b"xml ", &[]).repeat(300)),
    );
    put(
        boxes,
        "short_cmap_form0".into(),
        prefixed(&[0x3C], &palette_and_short_cmap().concat()),
    );
    put(
        boxes,
        "bad_bpcc_form1".into(),
        prefixed(&[0x3D], &synth::bx(b"bpcc", &[7, 7])),
    );

    let incremental = out.entry("incremental_decode").or_default();
    let mut files = jp2_files;
    files.extend(
        fixtures
            .into_iter()
            .filter(|(_, b)| b.starts_with(&[0xFF, 0x4F])),
    );
    for (name, bytes) in files {
        // The palette of 1024 entries is longer than the target's cap.
        if bytes.len() + 6 > MAX_LEN {
            continue;
        }
        put(
            incremental,
            format!("set_{name}"),
            prefixed(&[0x40, 0, 0, 0, 0, 0], &bytes),
        );
        put(incremental, name, bytes);
    }
    // The fuzzer-made seeds of the incremental tests carry their own control
    // bytes, so they go in as they are.
    let mut made: Vec<PathBuf> = std::fs::read_dir(synth::fixtures("incremental"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    made.sort();
    for path in made {
        let bytes = synth::read_file(&path);
        let name = path.file_name().unwrap().to_str().unwrap();
        if bytes.len() <= MAX_LEN && !LEFT_OUT.contains(&name) {
            put(incremental, format!("incremental_{name}"), bytes);
        }
    }
    out
}

/// Every file under `dir`, sorted.
fn files_under(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            files_under(&path, out);
        } else {
            out.push(path);
        }
    }
}

/// Whether `window` is mostly one byte (more than three quarters of it),
/// padding such as a zero fill or a stretch of `0x80`, not something copied.
fn padding(window: &[u8]) -> bool {
    let mut counts = [0usize; 256];
    for &b in window {
        counts[usize::from(b)] += 1;
    }
    counts.iter().any(|&c| c * 4 > window.len() * 3)
}

/// Fail if a seed has a run of [`RESTRICTED_RUN`] bytes in common with a file
/// under [`RESTRICTED_DIRS`] (a codestream or JP2 family file), apart from
/// windows that are mostly one byte ([`padding`]). Every window of each seed is hashed, and each
/// restricted file is scanned with a rolling hash; a hash hit is compared
/// byte for byte. Only where those directories exist: not in the package.
fn assert_no_restricted_run(seeds: &Seeds) {
    const BASE: u64 = 0x100_0000_01b3;
    let n = RESTRICTED_RUN;
    // base^(n - 1), to take the oldest byte out of the rolling hash.
    let top = (1..n).fold(1u64, |p, _| p.wrapping_mul(BASE));
    let hash = |w: &[u8]| {
        w.iter().fold(0u64, |h, &b| {
            h.wrapping_mul(BASE).wrapping_add(u64::from(b) + 1)
        })
    };
    let mut windows: HashMap<u64, Vec<(&str, &str, usize)>> = HashMap::new();
    for (target, files) in seeds {
        for (name, bytes) in files {
            for (at, w) in bytes.windows(n).enumerate() {
                if padding(w) {
                    continue;
                }
                windows.entry(hash(w)).or_default().push((target, name, at));
            }
        }
    }
    let mut shared: Vec<String> = Vec::new();
    let mut restricted = Vec::new();
    for dir in RESTRICTED_DIRS {
        files_under(&synth::fixtures(dir), &mut restricted);
    }
    for path in restricted {
        // Codestreams and JP2 family files: the reference images (`.pgx`)
        // and the notes are not what a seed could be made from.
        let coded = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| matches!(e, "j2k" | "j2c" | "jp2" | "jph" | "jpf" | "jpx"));
        if !coded {
            continue;
        }
        let bytes = synth::read_file(&path);
        if bytes.len() < n {
            continue;
        }
        let mut h = hash(&bytes[..n]);
        for at in 0..=bytes.len() - n {
            if at > 0 {
                h = h
                    .wrapping_sub((u64::from(bytes[at - 1]) + 1).wrapping_mul(top))
                    .wrapping_mul(BASE)
                    .wrapping_add(u64::from(bytes[at + n - 1]) + 1);
            }
            for &(target, name, from) in windows.get(&h).into_iter().flatten() {
                if seeds[target][name][from..from + n] == bytes[at..at + n] {
                    let found = format!("{target}/{name} shares {n} bytes with {}", path.display());
                    if !shared.contains(&found) {
                        shared.push(found);
                    }
                }
            }
        }
    }
    assert!(
        shared.is_empty(),
        "do not copy a restricted fixture into a seed: {shared:#?}"
    );
}

fn seed_dir() -> PathBuf {
    match std::env::var_os("J2K_FUZZ_SEED_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/seeds"),
    }
}

/// Rewrite `fuzz/seeds`: `cargo test --test fuzz_seed_corpus -- --ignored`.
#[test]
#[ignore = "writes fuzz/seeds"]
fn write_seeds() {
    // In the published package the fixtures are missing and `fuzz/` is
    // absent: there is nothing to write.
    if skip::excluded() {
        return;
    }
    assert_no_restricted_run(&seeds());
    let dir = seed_dir();
    for (target, files) in seeds() {
        let target_dir = dir.join(target);
        let _ = std::fs::remove_dir_all(&target_dir);
        std::fs::create_dir_all(&target_dir).unwrap();
        for (name, bytes) in files {
            std::fs::write(target_dir.join(name), bytes).unwrap();
        }
    }
}

#[test]
fn committed_seeds_are_what_the_generator_writes() {
    // `fuzz/` is a nested package, so the published package has no seeds.
    if skip::excluded() {
        return;
    }
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/seeds");
    assert_no_restricted_run(&seeds());
    for (target, files) in seeds() {
        let target_dir = dir.join(target);
        let mut on_disk: Vec<String> = std::fs::read_dir(&target_dir)
            .unwrap_or_else(|e| panic!("{}: {e}", target_dir.display()))
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        on_disk.sort();
        let wanted: Vec<String> = files.keys().cloned().collect();
        assert_eq!(
            on_disk, wanted,
            "{target}: the seed names differ: regenerate with \
             `cargo test --test fuzz_seed_corpus -- --ignored write_seeds`"
        );
        for (name, bytes) in &files {
            let committed = synth::read_file(target_dir.join(name));
            assert!(
                committed == *bytes,
                "{target}/{name} differs: regenerate with \
                 `cargo test --test fuzz_seed_corpus -- --ignored write_seeds`"
            );
        }
    }
}
