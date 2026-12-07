//! Every committed `header_split` seed (`tests/fixtures/incremental/`
//! `header_split_*.seed`), replayed through the target's oracle
//! (`support/header_oracle.rs`), so that `cargo test` checks both sides of
//! each `header()` call on them without a fuzzer: a hold needs bytes that
//! can change the error, and an error given must be one no bytes change,
//! under the largest sample limit they can bring too.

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

use std::path::Path;

#[test]
fn every_header_split_seed_passes_the_oracle() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/incremental");
    let mut seeds: Vec<_> = std::fs::read_dir(&dir)
        .expect("the incremental fixtures")
        .map(|entry| entry.expect("a directory entry").path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("header_split_") && name.ends_with(".seed"))
        })
        .collect();
    seeds.sort();
    // The committed seeds, so that a lost glob does not pass on nothing.
    assert!(
        seeds.len() >= 17,
        "{} seeds in {}",
        seeds.len(),
        dir.display()
    );
    for seed in &seeds {
        let input = std::fs::read(seed).expect("a seed");
        let name = seed.file_name().unwrap().to_string_lossy().into_owned();
        if let Err(panic) = std::panic::catch_unwind(|| header_oracle::run(&input)) {
            let message = panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default();
            panic!("{name}: {message}");
        }
    }
}

/// The file of `header_split_xlbox_after_codestream_address_space.seed`
/// (#841): a JP2 file whose one tile, under a reduction of 19, holds more
/// code-blocks than the target can address, closed by its `EOC`, then an
/// `lcor` box of `LBox` 1 that the input ends inside, here 7 bytes into its
/// `XLBox`. The seed ends 5 bytes in; 7 bring the box's least length to
/// 4352 bytes, a suffix short enough to build here.
fn xlbox_cut_after_the_codestream() -> Vec<u8> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/incremental");
    let seed = std::fs::read(dir.join("header_split_xlbox_after_codestream_address_space.seed"))
        .expect("the seed");
    let file = &seed[12..];
    let eoc = file
        .windows(2)
        .rposition(|pair| pair == [0xFF, 0xD9])
        .expect("an `EOC`");
    let lcor = [0, 0, 0, 1, b'l', b'c', b'o', b'r', 0, 0, 0, 0, 0, 0, 0x11];
    [&file[..eoc + 2], &lcor[..]].concat()
}

/// A JP2 file cut inside the `XLBox` of a box after the codestream holds a
/// refusal no cap lifts, as `docs/stability.md` has it ("In a JP2 file, it
/// holds every such error while a box after the codestream can still turn
/// at fault"): a suffix that completes the box and puts an `ftyp` after it
/// brings a fault that `read_header_with` gives first. The oracle's
/// `replaceable` finds such a suffix.
#[test]
fn a_refusal_before_a_box_cut_inside_its_xlbox_is_held() {
    let bytes = xlbox_cut_after_the_codestream();
    let options = rust_j2k::DecodeOptions::default()
        .with_resolution_reduction(19)
        .with_strict(false);
    let mut decoder = rust_j2k::IncrementalDecoder::new(options.clone()).expect("the options");
    decoder.feed(&bytes);
    let held = decoder.header();
    assert!(matches!(held, Ok(Some(_))), "{held:?}");
    let refused = rust_j2k::read_header_with(&bytes, &options);
    assert!(
        matches!(&refused, Err(rust_j2k::Error::Limit(limit))
            if limit.kind() == rust_j2k::LimitKind::AddressSpace && limit.retry_with().is_none()),
        "{refused:?}"
    );
    // The box completed: the last byte of its `XLBox`, the zeros to its
    // length of 0x1100, then an `ftyp`, which must be the second box.
    let ftyp = [
        0, 0, 0, 20, b'f', b't', b'y', b'p', b'j', b'p', b'2', b' ', 0, 0, 0, 0, b'j', b'p', b'2',
        b' ',
    ];
    let mut longer = bytes.clone();
    longer.push(0);
    longer.resize(longer.len() + 0x1100 - 16, 0);
    longer.extend(ftyp);
    let replaced = rust_j2k::read_header_with(&longer, &options);
    assert!(
        matches!(&replaced, Err(rust_j2k::Error::FileFormat(message)) if message.to_string().contains("`ftyp`")),
        "{replaced:?}"
    );
    assert!(replaceable::replaceable(&bytes, &options));
}

/// The same file with an `XLBox` of 0x0000_0001_0010_0000, cut 14 bytes
/// into the box: its high half is nonzero, so it is 2^32 or more whatever
/// follows, and OpenJPEG's walk after the codestream stops there for good.
/// `header` gives the refusal, and `replaceable` finds no suffix that
/// changes it (where it took the low half alone, it would).
#[test]
fn a_refusal_before_an_xlbox_of_2_32_or_more_is_given() {
    let whole = xlbox_cut_after_the_codestream();
    let at = whole.len() - 15;
    let xlbox = 0x0000_0001_0010_0000u64.to_be_bytes();
    let bytes = [&whole[..at + 8], &xlbox[..6]].concat();
    let options = rust_j2k::DecodeOptions::default()
        .with_resolution_reduction(19)
        .with_strict(false);
    let mut decoder = rust_j2k::IncrementalDecoder::new(options.clone()).expect("the options");
    decoder.feed(&bytes);
    let given = decoder.header();
    assert!(
        matches!(&given, Err(rust_j2k::Error::Limit(limit))
            if limit.kind() == rust_j2k::LimitKind::AddressSpace && limit.retry_with().is_none()),
        "{given:?}"
    );
    assert!(!replaceable::replaceable(&bytes, &options));
}
