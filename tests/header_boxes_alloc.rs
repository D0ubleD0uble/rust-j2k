//! Every box the JP2 metadata reports or reads is read once, and a header
//! that holds it shares it: the guard for the whole class of per-call
//! copies, whatever box a later change adds.
//!
//! One file holds a large box of each type the metadata reports or reads:
//! an `ftyp` of 262144 compatibility codes (1 MiB), and in the `jp2h` a
//! `pclr` of 1024 entries by 8-bit columns, its `cmap`, a `cdef` of 65535
//! entries, a second `colr` with a 256 KiB profile and a `res `. Before
//! the codestream it holds an `rreq` with masks of 255 bytes, an `xml `, a
//! `uuid`, a `jp2i` and a `uinf` of 4096 UUIDs, then 200 small `uuid` and
//! 200 small `uinf` boxes, and after it the same again with a `colr`. A
//! call of `IncrementalDecoder::header` with nothing new fed must allocate
//! a few KiB, and each header held must add a few hundred bytes, whatever
//! the boxes hold and however many there are: under 4 KiB and 1 KiB with 3
//! palette columns (888 and 98 bytes, measured). Each column is an output
//! channel, which the plans and the header hold an entry of in a `Vec`
//! built for the options, so with 255 columns a call allocates under 40
//! KiB and a header holds under 8 KiB (30120 and 6650 bytes). The same
//! holds while the codestream is fed 4 KiB at a time, and each header then
//! shares the first one's lists.
//!
//! The header boxes the walk before the codestream records are recorded
//! once too: a `jp2h` of 10000 `bpcc` children, 10000 `jp2h` boxes and
//! 10000 `colr` boxes misplaced at the top level after the `jp2h` each
//! cost a later call what a file of one `jp2h` does (648 bytes), not a
//! 24-byte record a box (787 KB to 1.3 MB a call before).
//!
//! The bytes are counted with a counting global allocator, so this file holds
//! a single test. The shim is in `tests/support/alloc.rs`.

#[path = "support/alloc.rs"]
mod alloc;
#[path = "support/synth.rs"]
mod synth;
use alloc::{ALLOCATED, CURRENT, PEAK};
use std::sync::atomic::Ordering;

use rust_j2k::{DecodeOptions, IncrementalDecoder, read_header};

#[global_allocator]
static ALLOCATOR: alloc::PeakAlloc = alloc::PeakAlloc;

/// A `uinf` of `ids` UUIDs and a URL of 1 KiB.
fn uinf(ids: u16) -> Vec<u8> {
    let mut ulst = ids.to_be_bytes().to_vec();
    for id in 0..ids {
        ulst.extend([id as u8; 16]);
    }
    let mut url = vec![0; 4];
    url.extend(vec![b'x'; if ids > 1 { 1024 } else { 1 }]);
    synth::bx(
        b"uinf",
        &[synth::bx(b"ulst", &ulst), synth::bx(b"url ", &url)].concat(),
    )
}

/// An `rreq` of 255-byte masks and 1000 features of each kind.
fn rreq() -> Vec<u8> {
    let mut payload = vec![255];
    payload.extend([0xFF; 255]);
    payload.extend([0xFF; 255]);
    payload.extend(1000u16.to_be_bytes());
    for feature in 0..1000u16 {
        payload.extend(feature.to_be_bytes());
        payload.extend([feature as u8; 255]);
    }
    payload.extend(1000u16.to_be_bytes());
    for feature in 0..1000u16 {
        payload.extend([feature as u8; 16]);
        payload.extend([feature as u8; 255]);
    }
    synth::bx(b"rreq", &payload)
}

/// The boxes the metadata reports at the top level, `fill` bytes each:
/// one large one of each type, then 200 small `uuid` and 200 small `uinf`
/// boxes.
fn reported(fill: u8) -> Vec<Vec<u8>> {
    let mut uuid = vec![fill; 16];
    uuid.extend(vec![fill; 256 << 10]);
    let mut boxes = vec![
        synth::bx(b"xml ", &vec![fill; 256 << 10]),
        synth::bx(b"uuid", &uuid),
        synth::bx(b"jp2i", &vec![fill; 256 << 10]),
        uinf(4096),
        rreq(),
    ];
    for at in 0..200u8 {
        boxes.push(synth::bx(b"uuid", &[at; 17]));
        boxes.push(uinf(1));
    }
    boxes
}

/// The file, with a palette of `columns` columns and a tile-part of
/// `tile` bytes of packet data, the bytes of the boxes the metadata reports
/// or reads, and where the packet data starts.
fn file(columns: usize, tile: usize) -> (Vec<u8>, usize, usize) {
    let siz = synth::siz_body([4, 4, 0, 0, 4, 4, 0, 0], &[[7, 1, 1]]);
    let mut codestream = vec![0xFF, 0x4F];
    codestream.extend(synth::seg(0xFF51, &siz));
    codestream.extend(synth::seg(0xFF52, &synth::cod_body(1, 0, 0, 0)));
    codestream.extend(synth::seg(0xFF5C, &synth::qcd_none_body(2, &[8])));
    let header = codestream.len();
    codestream.extend(synth::tile_part(0, 0, 1, &[], &vec![0; tile.max(1)]));
    codestream.extend([0xFF, 0xD9]);

    let mut ftyp = b"jp2 \0\0\0\0".to_vec();
    for code in 0..(1u32 << 18) {
        ftyp.extend(if code == 7 {
            *b"jp2 "
        } else {
            code.to_be_bytes()
        });
    }
    let ftyp = synth::bx(b"ftyp", &ftyp);

    let mut pclr = 1024u16.to_be_bytes().to_vec();
    pclr.push(columns as u8);
    pclr.extend(vec![7; columns]);
    for entry in 0..1024 * columns {
        pclr.push(entry as u8);
    }
    let mut cmap = Vec::new();
    for column in 0..columns {
        cmap.extend([0, 0, 1, column as u8]);
    }
    let cdef: Vec<_> = (0..u16::MAX)
        .map(|i| (i % columns as u16, 65535, 65535))
        .collect();
    let profile = synth::bx(b"colr", &synth::colr_icc(&vec![1; 256 << 10]));
    let jp2h = [
        synth::ihdr_for(&codestream),
        synth::bx(b"colr", &synth::colr_enum(16)),
        profile.clone(),
        synth::bx(b"pclr", &pclr),
        synth::bx(b"cmap", &cmap),
        synth::cdef(&cdef),
        synth::bx(
            b"res ",
            &synth::bx(b"resc", &[0, 1, 0, 1, 0, 1, 0, 1, 0, 0]),
        ),
    ];
    let before = reported(1);
    let mut after = reported(2);
    after.push(profile);

    let mut bytes = synth::JP2_SIGNATURE.to_vec();
    bytes.extend(&ftyp);
    bytes.extend(synth::bx(b"jp2h", &jp2h.concat()));
    bytes.extend(before.concat());
    // The `jp2c` box header, the main header and the `SOT` and `SOD`.
    let data = bytes.len() + 8 + header + 14;
    bytes.extend(synth::bx(b"jp2c", &codestream));
    bytes.extend(after.concat());
    let boxes = ftyp.len()
        + jp2h[1..].iter().map(Vec::len).sum::<usize>()
        + before.iter().chain(&after).map(Vec::len).sum::<usize>();
    (bytes, boxes, data)
}

/// What `run` allocates over the bytes live before it: the most live at
/// once, all it allocated, and what is still live after it.
fn measure(run: impl FnOnce()) -> (usize, usize, usize) {
    let before = CURRENT.load(Ordering::SeqCst);
    let allocated = ALLOCATED.load(Ordering::SeqCst);
    PEAK.store(before, Ordering::SeqCst);
    run();
    (
        PEAK.load(Ordering::SeqCst) - before,
        ALLOCATED.load(Ordering::SeqCst) - allocated,
        CURRENT.load(Ordering::SeqCst).saturating_sub(before),
    )
}

/// Files of many header boxes before the codestream, by name: a `jp2h` of
/// `n` `bpcc` children, `n` `jp2h` boxes, and `n` `colr` boxes misplaced at
/// the top level after the `jp2h`, which OpenJPEG reads as though they were
/// in it.
fn many_header_boxes(n: usize) -> [(&'static str, Vec<u8>); 3] {
    let siz = synth::siz_body([4, 4, 0, 0, 4, 4, 0, 0], &[[7, 1, 1]]);
    let mut codestream = vec![0xFF, 0x4F];
    codestream.extend(synth::seg(0xFF51, &siz));
    codestream.extend(synth::seg(0xFF52, &synth::cod_body(1, 0, 0, 0)));
    codestream.extend(synth::seg(0xFF5C, &synth::qcd_none_body(2, &[8])));
    codestream.extend(synth::tile_part(0, 0, 1, &[], &[0]));
    codestream.extend([0xFF, 0xD9]);
    let colr = synth::bx(b"colr", &synth::colr_enum(16));
    let jp2h = [synth::ihdr_for(&codestream), colr.clone()];

    let mut bpcc = jp2h.to_vec();
    bpcc.extend(vec![synth::bx(b"bpcc", &[7]); n]);
    let mut repeated = synth::JP2_SIGNATURE.to_vec();
    repeated.extend(synth::ftyp_jp2());
    for _ in 0..n {
        repeated.extend(synth::bx(b"jp2h", &jp2h.concat()));
    }
    repeated.extend(synth::bx(b"jp2c", &codestream));
    [
        (
            "a jp2h of bpcc children",
            synth::jp2_file(&bpcc, &[], &codestream, &[]),
        ),
        ("repeated jp2h boxes", repeated),
        (
            "misplaced top-level colr boxes",
            synth::jp2_file(&jp2h, &vec![colr; n], &codestream, &[]),
        ),
    ]
}

#[test]
fn every_header_box_is_read_once_and_shared() {
    // The header boxes are recorded once: a later call allocates what one
    // of a file with one `jp2h` does, 648 bytes measured.
    for (name, bytes) in many_header_boxes(10_000) {
        let (_, once, _) = measure(|| drop(read_header(&bytes).unwrap()));
        eprintln!("{name}: read_header allocated {once} bytes");
        if name == "a jp2h of bpcc children" {
            // A 24-byte record a box, in a list that grows by doubling to
            // 16384 entries: 786432 bytes in all, and 2969 more for the
            // rest. A read whose walks are let go keeps no shrunk copy.
            assert!(
                once < 786432 + (8 << 10),
                "{name}: read_header allocated {once}"
            );
        }
        let mut decoder = IncrementalDecoder::new(DecodeOptions::default()).unwrap();
        decoder.feed(&bytes);
        let first = decoder.header().unwrap().unwrap();
        let mut again = None;
        let (_, allocated, _) = measure(|| again = Some(decoder.header().unwrap().unwrap()));
        eprintln!("{name}: a call with nothing new allocated {allocated} bytes");
        assert_eq!(again.as_ref(), Some(&first), "{name}");
        assert!(allocated < 1 << 10, "{name}: a call allocated {allocated}");
    }

    // (palette columns, a call's allocation, a header's own heap)
    for (columns, call, own) in [(3, 4 << 10, 1 << 10), (255, 40 << 10, 8 << 10)] {
        let (bytes, boxes, _) = file(columns, 0);
        let per_byte = |n: usize| n as f64 / boxes as f64;

        // One-shot: each box is built once and held once.
        let mut header = None;
        let (peak, allocated, held) = measure(|| header = Some(read_header(&bytes).unwrap()));
        let jp2 = header.as_ref().unwrap().jp2.as_ref().unwrap();
        assert_eq!(jp2.file_type.compatibility.len(), 1 << 18);
        let palette = jp2.palette.as_ref().unwrap();
        assert_eq!(
            (palette.entry_count(), palette.columns().len()),
            (1024, columns)
        );
        assert_eq!(jp2.channel_definitions.as_ref().unwrap().len(), 65535);
        assert_eq!(jp2.color_specifications.len(), 2);
        assert_eq!(jp2.xml.len(), 2);
        assert_eq!((jp2.uuid.len(), jp2.uuid_info.len()), (402, 402));
        assert_eq!(jp2.uuid_info[201].ids.len(), 4096);
        assert!(jp2.reader_requirements.is_some());
        eprintln!(
            "{columns} columns: read_header of {boxes} bytes of boxes: peak {:.2}, allocated \
             {:.2}, held {:.2} bytes a byte",
            per_byte(peak),
            per_byte(allocated),
            per_byte(held)
        );
        // Built once, so the peak is what is held, about 0.96 and 1.12
        // bytes for each byte of the boxes; over 1.4 when the plans and the
        // metadata each read a copy.
        assert!(per_byte(held) < 1.4, "held {held}");
        assert!(per_byte(peak) < 1.4, "peak {peak}");
        // No copy is held beside the one kept at the end: the peak is over
        // what is held by the walks' records of the boxes, 24 bytes a box
        // in lists that grow by doubling, and the entries of the channels:
        // about 35 KB.
        eprintln!(
            "{columns} columns: read_header peaks {} bytes over what it holds",
            peak - held
        );
        assert!(peak - held < 48 << 10, "peak {peak}, held {held}");
        drop(header);

        // Incremental: a call with nothing new fed shares what the last one
        // read, and a header held keeps nothing of its own but the entries
        // of the output channels.
        let mut decoder = IncrementalDecoder::new(DecodeOptions::default()).unwrap();
        decoder.feed(&bytes);
        let first = decoder.header().unwrap().unwrap();
        let mut again = None;
        let (_, allocated, held) = measure(|| again = Some(decoder.header().unwrap().unwrap()));
        let mut more = Vec::with_capacity(10);
        let (_, _, held_ten) = measure(|| {
            for _ in 0..10 {
                more.push(decoder.header().unwrap().unwrap());
            }
        });
        eprintln!(
            "{columns} columns: header: a call with nothing new allocated {allocated} bytes, \
             its header holds {held}, 10 more hold {held_ten}"
        );
        assert_eq!(again.as_ref(), Some(&first));
        assert!(
            allocated < call,
            "a call with nothing new allocated {allocated}"
        );
        assert!(held < own, "a header holds {held}");
        assert!(held_ten < 10 * own, "10 headers hold {held_ten}");
        drop((first, again, more));

        // Streaming: while the tile-part comes in, the codestream's end is
        // not found, so the walk after it starts again on each feed. Each
        // call still shares what the first read of the boxes before the
        // codestream built, and allocates as one with nothing new does.
        let (bytes, _, data) = file(columns, 1 << 20);
        let mut decoder = IncrementalDecoder::new(DecodeOptions::default()).unwrap();
        decoder.feed(&bytes[..data + 4096]);
        let first = decoder.header().unwrap().unwrap();
        let first_jp2 = first.jp2.as_ref().unwrap();
        let mut most = 0;
        let mut fed = data + 4096;
        while fed < bytes.len() {
            let next = (fed + 4096).min(bytes.len());
            decoder.feed(&bytes[fed..next]);
            fed = next;
            let mut header = None;
            let (_, allocated, _) = measure(|| header = Some(decoder.header().unwrap().unwrap()));
            let header = header.unwrap();
            let jp2 = header.jp2.as_ref().unwrap();
            assert!(std::ptr::eq(
                &jp2.file_type.compatibility[7],
                &first_jp2.file_type.compatibility[7]
            ));
            assert!(std::ptr::eq(
                &jp2.palette.as_ref().unwrap().columns()[0],
                &first_jp2.palette.as_ref().unwrap().columns()[0]
            ));
            let (cdef, first_cdef) = (
                jp2.channel_definitions.as_ref().unwrap(),
                first_jp2.channel_definitions.as_ref().unwrap(),
            );
            assert!(std::ptr::eq(&cdef[65534], &first_cdef[65534]));
            assert!(std::ptr::eq(
                &jp2.color_specifications[1].payload[0],
                &first_jp2.color_specifications[1].payload[0]
            ));
            assert!(std::ptr::eq(
                &jp2.xml[0].payload[0],
                &first_jp2.xml[0].payload[0]
            ));
            assert!(std::ptr::eq(
                &jp2.uuid_info[0].ids[4095],
                &first_jp2.uuid_info[0].ids[4095]
            ));
            let (rreq, first_rreq) = (
                jp2.reader_requirements.as_ref().unwrap(),
                first_jp2.reader_requirements.as_ref().unwrap(),
            );
            assert!(std::ptr::eq(
                &rreq.vendor_features[999],
                &first_rreq.vendor_features[999]
            ));
            if fed < data + (1 << 20) {
                most = most.max(allocated);
            }
        }
        eprintln!(
            "{columns} columns: header while the tile-part is fed 4 KiB at a time: a call \
             allocated at most {most} bytes"
        );
        assert!(most < call, "a call while streaming allocated {most}");
    }
}
