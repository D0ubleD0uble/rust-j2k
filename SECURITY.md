# Security Policy

## Reporting a vulnerability

If rust-j2k panics, hangs or allocates more than the limits allow, on any
input at the default limits, that is a bug, even when it has no security
impact. Please report it privately, not in a public issue or pull request.

Use GitHub's private vulnerability reporting: open the repository's
**Security** tab and choose **Report a vulnerability**. This opens a private
advisory that only you and we can see. Include:

- the affected version;
- the `DecodeOptions` you used, such as `strict` off or a raised limit;
- the input bytes. For a fuzzer find, send the artifact and name the target
  that found it. We replay it with
  `cargo +nightly fuzz run <target> <artifact>`.

We aim to acknowledge a report within a few days and to agree on a fix and
disclosure timeline with you.

Open a public issue instead for a wrong decode, a valid file refused for a
reason the README doesn't list, or an `Error::Inconsistent`. Three things are
expected behavior, not bugs: a wrong image from damaged data (JPEG 2000 has no
checksum, so some damage can't be detected), an abort when the machine runs
out of memory within the default limits, and an abort after you lift a limit
with `Unlimited` and memory runs out.

## Supported versions

Fixes land in the latest `0.x` release. A security fix may lower a default
limit in a patch release, and the CHANGELOG lists it.

| Version | Supported |
| --- | --- |
| 0.6.x | Yes |
| < 0.6 | No |

## What counts as a vulnerability

rust-j2k is a decoder: it reads binary input it did not produce, and that
input may be hostile. With the default limits, the public functions (`decode`,
`decode_with`, `read_header` and `read_header_with`) and the
`IncrementalDecoder` methods (`new`, `feed`, `refine`, `header`, `finish` and
the setters) return either a result or a typed `Error` for any input. They
never panic, read out of bounds or hang, and they allocate at most what the
limits allow. For the one-shot functions that is about 6.4 GiB at peak for an
input of up to 64 MiB, and about 102 bytes per byte of input past that, plus
up to about 3.2 bytes for each byte of JP2 metadata boxes, about 4.6 MiB
more for the first `rreq` and about 1 MiB more for a palette (step 1 of
[Running a decode service](#running-a-decode-service)). An `IncrementalDecoder`
holds one decode's peak plus the packet walks it keeps, at most twice the
image's samples plus twice the walk of the largest tile walked so far, plus up
to twice the bytes fed. If the machine can't supply that, the process aborts, as
any Rust program does; that is not a bug. If a panic, an out-of-bounds read,
a hang or a larger allocation from any other input happens, report it as
above.

By default the decoded image may hold 2^29 samples (2 GiB as `i32`), or 8
samples per byte of input when that is more, so the limit grows past 64 MiB of
input. At 2^29 samples a decode peaks at about 2.7 GiB for a square tile, and at
up to about 6.4 GiB for a tile one sample wide. Past 64 MiB, a file whose
peak is its samples peaks at about 43 bytes per byte of input for a square
tile and up to about 102 for a tile one sample wide: about 4.1 GiB and 9.6
GiB for a 100 MB file, input included (scaled from measurements on smaller
images; see the [`decode`
docs](https://docs.rs/rust-j2k/latest/rust_j2k/fn.decode.html)). A file
that spends its bytes on code-block segments peaks past 43 with square
tiles too: a 96 MB file of one such tile after 39 tiles of samples peaked
at about 77 bytes per byte. About 102 is the bound for any file, plus up to
about 3.2 for each byte of JP2 metadata boxes, about 4.6 MiB more for
the first `rreq` and about 1 MiB more for a palette. Padding counts as input,
even in a conformant file (`COM` segments, a JP2 `xml ` box, bytes after `EOC`),
and it compresses well: 67 MB of zeros gzips to 65 KB. Bound the input's size
(step 1 of [Running a decode service](#running-a-decode-service)).
Past 64 MiB the worst-case peak is about 102 times that size, plus up to about
3.2 bytes for each byte of JP2 metadata boxes, about 4.6 MiB more for the first
`rreq`, about 1 MiB more for a palette, and, for an `IncrementalDecoder`, one
decode's peak plus the packet walks it keeps and the bytes fed (see below). A
one-tile 1 x 2^30 image followed by 128 MiB of zeros after `EOC` (134,283,241
bytes) decodes at the defaults (`strict` on) in 23.5 s with a peak RSS of 8.30
GiB, measured. The sample limit also sets how many code-blocks and precincts one
tile may hold: one for each 512 and each 2048 samples it allows, and at least
2^20 and 2^18. Their bookkeeping comes to at most about a third of the output
the same limit allows past the 2^29 floor, the same share at every size (see
"Code-blocks and precincts per tile" in
[`docs/resource-bounds.md`](docs/resource-bounds.md)).
For a ceiling that does not grow with the input, and the other limits to put
around a decode, see [Running a decode service](#running-a-decode-service). A
file past a limit is refused with `Error::Limit`, which is the guard working,
not a bug. These figures cover the one-shot decode functions. An
`IncrementalDecoder` keeps per-tile state between calls. It can hold one
decode's peak plus the packet walks it keeps, at most twice the image's
samples plus twice the walk of the largest tile walked so far (a change of
region or reduction keeps that walk), plus up to twice the bytes fed (their
`Vec` may hold twice their length in capacity) and a table of 24 bytes per
tile index up to the highest seen, about 1.5 MiB for 65535 tiles. Between
its calls, `header` also holds:

- while the main header is cut short, what its segments read so far set,
  about 13 MB at most;
- once the main header is whole, its parse: about 80 bytes for each
  component plus the steps and precinct sizes of its overrides, 8.7 MB for
  16384 components with the most a component can hold, and 16 bytes for
  each `PPM` segment, but none of the `PPM` data;
- for the tiles over a cap, about 140 bytes for each tile counted under its
  own header and up to 9 bytes for each other tile, plus a few hundred
  bytes;
- once a call has walked the tile-parts for the decode's error, that walk's
  heap: up to 14 bytes a tile of the grid, and the coding of each tile that
  later tile-parts restate with headers that differ;
- in a JP2 file, the walks past the boxes before the codestream, 2512 bytes
  and up to five error messages, and 184 bytes for what the walk read of the
  boxes before the codestream. Of a box after the codestream it holds
  nothing but, for a last box of length 0, a fixed record of where its read
  stopped, 152 of those 2512 bytes, and, for a box the metadata reports, a
  24-byte record until the box is in the lists below. After an error that
  more bytes cannot lift, found before the metadata is read, it keeps no
  list of the boxes before the codestream unless boxes after it are listed
  (a refusal of the options or a limit keeps them);
- in a JP2 file, a 24-byte record (12 on a 32-bit target) for each header box
  (`bpcc`, `pclr`, `cmap`, `cdef`) in or after `jp2h` before the
  codestream, and for each `res ` in it, made once and shared by every later
  call, in blocks of 64 that never move once full: at most 3.2 bytes for each
  byte of those boxes, plus 128 bytes. A `colr` gets no such record: it is
  held once, as its entry in the metadata's list below;
- in a JP2 file, the boxes the metadata reports (`xml `, `uuid`, `jp2i`,
  `uinf`, the first `rreq`), each read once and shared by every later
  header: an entry of 24 to 56 bytes (20 to 36 on a 32-bit target) and, for a
  payload of over 15 bytes, its bytes, in an allocation shared with the
  payloads read in the same call, behind a 16-byte header (8 on a 32-bit
  target). That is at most about 3 bytes for each byte of such boxes fed,
  whatever the pieces: 3.1 measured for 8-byte `xml ` boxes, 2.7 for 9-byte
  ones, and 2.4 for 24-byte ones fed one box a call. The first `rreq` holds
  an entry of 32 or 40 bytes (24 or 36 on a 32-bit target) for each
  feature, at most about 4.6 MiB more, read once and shared the same way;
- in a JP2 file, the `ftyp` codes (4 bytes each), the `cdef` entries (10
  bytes each) and the palette (4 bytes for each entry of a column, at most
  about 1 MiB), read once and shared the same way;
- in a JP2 file, the `colr` list (`jp2::Lists::colr`, a `MetadataList`): an
  entry of 32 bytes (24 on a 32-bit target) for each `colr` box before the
  codestream, so bounded by the header boxes there, with its payload held as
  above;
- in a JP2 file decoded under `ColorOutput::Srgb` with an ICC profile, what
  the plan read of the profile and built from it, kept so that a later call
  builds none of it again: its curves and a transform for each output
  format, at most three, of 50 to 400 KB each, until a call plans another
  profile.

The `IncrementalDecoder::header` rustdoc gives each of these in full (see also
"Work and memory" in
[`docs/incremental-decoding.md`](docs/incremental-decoding.md)).

For input from a source you trust, `DecodeOptions` can raise these limits
(`Raised`, on a `SampleLimit` or `WorkLimit`) or remove them (`Unlimited`). A
decode under a raised or removed limit may take as long, and allocate as much,
as the file asks. If an allocation fails under `SampleLimit::Unlimited`, the
process aborts, as Rust's allocation failures do.

Three things back the promise. The library has no `unsafe` code
(`#![forbid(unsafe_code)]` enforces it at compile time), so a malformed input
cannot cause undefined behavior: a bug can give a wrong value, panic, hang or
allocate too much, but not corrupt memory. It has no runtime dependencies, Rust
or C, so no third-party codec brings its own memory-safety bugs. And it is
fuzzed: cargo-fuzz targets feed arbitrary bytes to the public functions and to
each decoding stage, and CI runs a short fuzz session on every pull request.
[fuzz/README.md](https://github.com/D0ubleD0uble/rust-j2k/blob/main/fuzz/README.md)
lists the targets.

## Running a decode service

The limits above bound each decode on its own. None of them bounds time. To
decode files from outside, put these around the decode. The method behind each
figure is in [Figures for a decode
service](docs/resource-bounds.md#figures-for-a-decode-service).

1. **Cap the input.** Bound the size of the input you accept, measured in
   memory after any decompression. The decode holds it, padding counts as
   input and raises the default sample limit, and the tile-part parse keeps a
   record of under 1 KiB for each tile the input carries, at most about 52
   times the input plus 128 KiB (see "The sample limit" in
   [`docs/resource-bounds.md`](docs/resource-bounds.md)). The JP2 box walk
   keeps a 24-byte record for each box it reads or reports and for each box
   after the codestream that OpenJPEG reads or the metadata reports, and the
   image's metadata keeps an entry and a copy of
   the payload for each `xml `, `uuid`, `jp2i`, `uinf` and `colr` box: a
   payload of up to 15 bytes in the entry, and the longer ones read together in
   one allocation. So a file padded with small metadata boxes holds up to about
   8 bytes for each byte of them while the boxes are read, and up to about 3.2
   through the decode and after it, measured (a `jp2c` box longer than its
   codestream makes the boxes after it walked twice, which adds time but no
   records). The first `rreq` keeps an entry for each of its features, up
   to about 4.6 MiB more, which it also peaks at, and a palette 4 bytes for
   each entry of a column, up to about 1 MiB more. A box before the
   codestream that is neither read nor reported holds nothing (see "JP2 box
   records" in [`docs/resource-bounds.md`](docs/resource-bounds.md)).
2. **Set a fixed sample ceiling.** Set `DecodeOptions::sample_limit` to
   `SampleLimit::AtMost(n)`. The decode then holds at most `n` samples, `4·n`
   bytes of output, whatever the input's length or padding. The sample
   buffers peak at no more than about 3.2 times that (a square tile
   measured 1.35, resident). Plan on 3.2 x 4n for the samples, plus one
   tile's code-block and precinct records (about 0.8 GiB at the floors),
   plus up to about 65 bytes for each byte of input for code-block
   segment records, plus the input and the tile records above. The
   records of a tile do not shrink with `n`: a tile may hold at least 2^20
   code-blocks and 2^18 precincts at any ceiling, so below about
   `n` = 2^26 they, not the samples, set the peak. The segment term is
   the most heap measured for a byte of input, on files of one-byte
   codeword segments (each 11 header and body bits). Segments of no bytes,
   at about 3 header bits each, give more segments for a byte but less
   heap. The peaks are in [Figures for a decode
   service](docs/resource-bounds.md#figures-for-a-decode-service).
   A refusal under it is an `Error::Limit` with no retry, since you set the
   ceiling. The code-blocks and precincts a tile may hold are set from `n`
   too.
   - The count is the decode's own: every component the codestream codes, in
     every tile a region reads, a palette's expanded channels and sRGB
     output.
   - Do not count from `Header::components`. It lists the output channels,
     and a palettized JP2 file can map one of many codestream components.
     Measured: a 15,069-byte JP2 file of 31 components of 4096 x 4096, whose
     `cmap` maps one of them, reads as one channel of 16.7 M samples, and the
     decode at the defaults peaks at 2.03 GiB. `AtMost(2^28)` refuses it from
     the `SIZ`, which counts 520 M samples, in under a millisecond.
     `tests/sample_limit.rs`
     (`at_most_holds_the_codestream_and_the_palette_expansion`) asserts both
     refusals, `read_header_with` and `decode_with`, on the same header. The
     method is in [Figures for a decode
     service](docs/resource-bounds.md#figures-for-a-decode-service).
   - `read_header_with` under the same options is a quick early check. The
     decode can still refuse a file it admits: the header read checks the
     samples as the decode does, but the tile caps only where the main header
     shows them, and a tile-part header, or a tile past its step budget, can
     take a tile over a cap (the exceptions are listed on
     `read_header_with`). Keep the limits on the decode.
3. **Run each decode under a wall-clock timeout.** Give each decode its own
   `CancelToken` (`DecodeOptions::with_cancel`) and cancel it from a timer
   when the time is up. The decode then returns `Error::Canceled`, within 4
   ms on the files measured: it checks the token before each tile, packet and
   code-block and before the inverse wavelet of each tile-component, so the
   longest stretch between checks is one of those steps (see `CancelToken`).
   The library has no deadline of its own. For a hard stop that does not
   depend on those checks, run the decode in its own process. The work
   bounds make the time finite and let it grow with the input. Measured: a
   228,378-byte codestream built to spend 97% of the code-block work bound
   decodes at the defaults in 26 to 27 s on one core in a release build.
   That is the tier-1 time. Estimated: the bound allows max(2^26, 2^15 x
   the tile-data bytes) sample-passes at up to 8 ns each, so about 0.5 s at
   the floor and 0.25 ms a byte past it, about 120 s for 456 KB of the
   slowest data. A 456 KB file measured 52.7 s at the defaults (reported in
   #474). The sample path adds to it, and no work bound limits it: about 7
   ns for each sample the sample limit allows, so about 4 s at the default
   floor of 2^29 samples, even for a file of 102 bytes (measured 3.7 s, 2.0
   GiB peak). `AtMost(n)` bounds that term to about 7 ns x n. Padding after
   the tile data adds about 175 ns a byte, measured. Zero bytes inside a
   code-block's data count as tile data, and cost much more: a file that
   gzips to about 1 KB (196,526 bytes, 120,000 of them zeros in one
   code-block) measured 13 s at the defaults, about 108 µs a byte.
   `Raised(n)` on a work bound multiplies the time by up to `n`. Pick the
   timeout from your largest legitimate file, not from these figures. The
   method is in [Figures for a decode
   service](docs/resource-bounds.md#figures-for-a-decode-service).
4. **Size memory as concurrency times peak.** The bounds hold for each
   decode: nothing is shared between decodes, threads or decoders. So
   reserve one decode's peak (with its input) for each decode you run at
   once. Count a decode you stopped waiting for as running until it returns:
   a thread past its timeout keeps its memory. Only ending a process gives it
   back. For each live `IncrementalDecoder`, reserve during a refine one
   decode's peak plus the walks it keeps (at most twice the image's samples
   plus twice the walk of the largest tile walked so far), plus up to twice
   the bytes fed. Between calls it
   keeps less (measured: about one peak, 2.7 GiB on a 296 MB file, reported
   in #474). See "Work and memory" in
   [`docs/incremental-decoding.md`](docs/incremental-decoding.md), which also
   says when a streaming preview gets its first image.

Retry with higher limits only for input you trust, and cap the factor, as the
README's loop does.
