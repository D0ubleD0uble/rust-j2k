//! `IncrementalDecoder::header` on a JP2 file whose last box after the
//! codestream has length 0, so it runs to the end of the bytes fed and
//! grows with them. The decoder goes on with the children of such a `jp2h`
//! from the last whole one, and keeps the pass of a `colr`, `pclr`, `cmap`
//! or `cdef` there, instead of reading the box from its start on each call.
//!
//! Each file is fed in pieces of 1, 3 and 7 bytes, with `header` called
//! after each, and each call must give what a new decoder gives on the
//! same bytes, and what the two-sided oracle allows
//! (`tests/support/header_oracle.rs`): the same `Header` and metadata, the
//! same error, the same hold. The open box is of each type the check after
//! the codestream reads, and the children of the `jp2h` of every shape the
//! walk of them tells apart: whole and at fault in the state the boxes
//! before leave, of an `XLBox`, of length 0, shorter than their header, and
//! cut short. Each file is read with `raw_channels` off and on, and after a
//! header with no palette and one with a palette, its `cmap` and a `cdef`,
//! which the two settings leave held otherwise. Two more settings put a
//! whole box at fault before the open one, a `bpcc` of the wrong length or
//! a second `cdef`, so the fault of a whole box is given while the open box
//! still grows.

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

use inconsistent::checked;
use rust_j2k::{DecodeOptions, IncrementalDecoder};

/// A codestream of one 4 x 4 tile of one 8-bit component, no levels, and
/// an empty packet.
fn codestream() -> Vec<u8> {
    let siz = synth::siz_body([4, 4, 0, 0, 4, 4, 0, 0], &[[7, 1, 1]]);
    let mut bytes = vec![0xFF, 0x4F];
    bytes.extend(synth::seg(0xFF51, &siz));
    bytes.extend(synth::seg(0xFF52, &synth::cod_body(1, 0, 0, 0)));
    bytes.extend(synth::seg(0xFF5C, &synth::qcd_none_body(2, &[8])));
    bytes.extend(synth::tile_part(0, 0, 1, &[], &[0]));
    bytes.extend([0xFF, 0xD9]);
    bytes
}

fn gray() -> Vec<u8> {
    synth::bx(b"colr", &synth::colr_enum(17))
}

/// A `pclr` of 2 entries of one 8-bit column.
fn pclr() -> Vec<u8> {
    synth::bx(b"pclr", &[0, 2, 1, 7, 0, 255])
}

/// A `cmap` of one palette channel, from component 0 through column 0.
fn cmap() -> Vec<u8> {
    synth::bx(b"cmap", &[0, 0, 1, 0])
}

fn cdef() -> Vec<u8> {
    synth::cdef(&[(0, 0, 1)])
}

fn ihdr() -> Vec<u8> {
    synth::ihdr_for(&codestream())
}

fn free(count: usize) -> Vec<u8> {
    synth::bx(b"free", b"pad").repeat(count)
}

/// A gray JP2 file whose header boxes are `header` after the `ihdr`, then
/// the whole boxes `before` after the codestream, then a box of length 0
/// of type `kind` holding `payload`.
fn file(header: &[Vec<u8>], before: &[u8], kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let codestream = codestream();
    let boxes = [vec![ihdr()], header.to_vec()].concat();
    let mut bytes = synth::jp2_file(&boxes, &[], &codestream, &[]);
    bytes.extend(before);
    bytes.extend([0, 0, 0, 0]);
    bytes.extend(kind);
    bytes.extend(payload);
    bytes
}

/// The open boxes: a type and what it holds, with a name.
fn open_boxes() -> Vec<(&'static str, [u8; 4], Vec<u8>)> {
    let child_xl = [
        &[0, 0, 0, 1][..],
        b"free",
        &[0, 0, 0, 0, 0, 0, 0, 19],
        b"pad",
    ]
    .concat();
    let mut big_pclr = vec![0, 200, 3, 7, 0x8F, 3];
    big_pclr.extend((0..200 * 4).map(|i| i as u8));
    vec![
        (
            "jp2h, whole children that pass",
            *b"jp2h",
            [ihdr(), free(9), gray(), synth::bx(b"bpcc", &[7]), free(4)].concat(),
        ),
        (
            "jp2h, no ihdr",
            *b"jp2h",
            [free(6), gray(), free(3)].concat(),
        ),
        (
            "jp2h, a palette, its cmap and a cdef",
            *b"jp2h",
            [ihdr(), free(3), pclr(), free(2), cmap(), cdef(), free(5)].concat(),
        ),
        (
            "jp2h, a cmap first",
            *b"jp2h",
            [ihdr(), cmap(), free(4)].concat(),
        ),
        (
            "jp2h, a bpcc of the wrong length",
            *b"jp2h",
            [ihdr(), free(5), synth::bx(b"bpcc", &[7, 7]), free(5)].concat(),
        ),
        (
            "jp2h, two cdef",
            *b"jp2h",
            [ihdr(), cdef(), free(2), cdef(), free(2)].concat(),
        ),
        (
            "jp2h, a child shorter than its header",
            *b"jp2h",
            [ihdr(), free(3), vec![0, 0, 0, 3], b"free".to_vec(), free(3)].concat(),
        ),
        (
            "jp2h, a child of length 0",
            *b"jp2h",
            [ihdr(), free(3), vec![0, 0, 0, 0], b"free".to_vec(), free(3)].concat(),
        ),
        (
            "jp2h, a child of an XLBox, then a colr too short",
            *b"jp2h",
            [
                ihdr(),
                child_xl.clone(),
                free(2),
                synth::bx(b"colr", &[1, 0]),
            ]
            .concat(),
        ),
        (
            "jp2h, a child that runs past the box",
            *b"jp2h",
            [
                ihdr(),
                free(2),
                vec![0, 0, 0, 200],
                b"free".to_vec(),
                vec![0; 40],
            ]
            .concat(),
        ),
        ("pclr", *b"pclr", [big_pclr, vec![9; 30]].concat()),
        ("cmap", *b"cmap", vec![0, 0, 1, 0, 9, 9]),
        (
            "cdef",
            *b"cdef",
            vec![0, 2, 0, 0, 0, 0, 0, 1, 0, 1, 0, 0, 0, 2, 7],
        ),
        ("colr", *b"colr", synth::colr_icc(&[1; 12])),
        ("bpcc", *b"bpcc", vec![7, 7, 7]),
        ("free", *b"free", vec![0; 20]),
        ("ftyp", *b"ftyp", b"jp2 \0\0\0\0jp2 ".to_vec()),
    ]
}

/// A setting: its name, the header boxes after the `ihdr`, and the whole
/// boxes after the codestream before the open one.
type Setting = (&'static str, Vec<Vec<u8>>, Vec<u8>);

/// The settings each file is read in. A whole box at fault there comes before
/// the open box: a `bpcc` of the wrong length in both settings of
/// `raw_channels`, and a second `cdef` where the raw channels keep the
/// header's.
fn settings() -> Vec<Setting> {
    let palette = vec![gray(), pclr(), cmap(), cdef()];
    vec![
        ("no palette", vec![gray()], Vec::new()),
        (
            "a palette, its cmap and a cdef",
            palette.clone(),
            [free(2), synth::bx(b"jp2h", &[ihdr(), free(2)].concat())].concat(),
        ),
        (
            "a bpcc of the wrong length",
            vec![gray()],
            [free(1), synth::bx(b"bpcc", &[7, 7])].concat(),
        ),
        (
            "a palette and its cdef, then a cdef",
            palette,
            [free(1), cdef()].concat(),
        ),
    ]
}

#[test]
fn header_calls_on_a_last_box_of_length_0_give_what_a_new_decoder_gives() {
    let mut tally = Tally::default();
    for (header_name, header, before) in settings() {
        for (box_name, kind, payload) in open_boxes() {
            let bytes = file(&header, &before, &kind, &payload);
            for raw in [false, true] {
                let options = DecodeOptions::default().with_raw_channels(raw);
                for piece in [1, 3, 7] {
                    let mut decoder = IncrementalDecoder::new(options.clone()).unwrap();
                    let mut fed = 0;
                    while fed < bytes.len() {
                        let next = (fed + piece).min(bytes.len());
                        decoder.feed(&bytes[fed..next]);
                        fed = next;
                        let at = format!(
                            "{header_name}, then {box_name}, raw {raw}, pieces of {piece}, at \
                             {fed} of {}",
                            bytes.len()
                        );
                        let got = checked(decoder.header());
                        let mut fresh = IncrementalDecoder::new(options.clone()).unwrap();
                        fresh.feed(&bytes[..fed]);
                        let want = checked(fresh.header());
                        assert_eq!(format!("{got:?}"), format!("{want:?}"), "{at}");
                        let oracle = header_oracle::check(&got, &bytes[..fed], &options, &at);
                        let held = got.is_ok() && oracle.starts_with("Err(");
                        let seen = match &got {
                            Ok(Some(_)) if held => &mut tally.held,
                            Ok(Some(_)) => &mut tally.given,
                            Ok(None) => &mut tally.none,
                            Err(_) => &mut tally.refused,
                        };
                        *seen += 1;
                    }
                }
            }
        }
    }
    println!("{tally:?}");
    // Each answer is met: the header, the header holding back an error of
    // the box of length 0, an error no byte changes, and `None` before the
    // main header is whole.
    assert!(
        tally.held > 1000 && tally.given > 1000 && tally.refused > 100 && tally.none > 100,
        "{tally:?}"
    );
}

/// How many calls gave each answer.
#[derive(Debug, Default)]
struct Tally {
    given: usize,
    held: usize,
    refused: usize,
    none: usize,
}
