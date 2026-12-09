# Resource bounds

This decoder refuses a file whose header asks for far more memory or work
than its size justifies. OpenJPEG allocates and works as much as the header
asks for, so a file of under a kilobyte can make it run for many seconds
(an 819-byte file takes 20.6 s), and files of 295 KB to 10 MB can make it
allocate gigabytes. This decoder caps three such costs: the samples it
allocates, the packet-header walk (tier 2) and the code-block decoding
(tier 1). A file past a cap is refused with `Error::Limit` before the work
is done. The error's `LimitDetail` says which cap it was (`kind()`, a
`LimitKind`) and gives a `Raise::Raised(n)` to retry with
(`retry_with()`), and its message names both. A `Raise` converts into the
option's type: a `SampleLimit` for the sample limit and the tile caps it
sets, a `WorkLimit` for a work bound. A code-block work refusal, and
a refusal of a tile over the cap on code-blocks or precincts, also gives the
tile refused and the amount it needs, with its unit (`refused_at()`: a
`RefusedAt` with `tile()`, `amount()` and `unit()`, an `AmountUnit` of
sample-passes, code-blocks or precincts). Where such a refusal is
`AddressSpace` (see below), it gives them too. Under a sample
limit of `SampleLimit::AtMost` it gives no factor to retry with (see
[A fixed ceiling](#a-fixed-ceiling)).
For the samples it is the smallest factor that admits the image. For the two
work bounds, and for the code-blocks and precincts a tile holds, it is the
larger of the smallest factor that admits what the decode has seen and twice
the factor the bound ran under, and the file may need more, so a loop of
`raised_for` calls takes about log2 of the factor the file needs. It is
`None` when the refusal shows no factor. A caller can retry from `kind()`
and `retry_with()` without reading the message, and `DecodeOptions::raised_for`
sets the option. A retry can still fail with another error once past the cap.

| Bound | Default | Option in `DecodeOptions` | Margin over encoder output | Tests |
| ----- | ------- | ------------------------- | -------------------------- | ----- |
| [Samples](#the-sample-limit) | max(2^29, 8 × the input bytes) samples at the decode's reduction | `sample_limit` | about 1.5 times (a Sentinel-2 true-color image) | `tests/sample_limit.rs`, `tests/sample_limit_alloc.rs` |
| [Code-blocks and precincts per tile](#code-blocks-and-precincts-per-tile) | max(2^20, samples allowed / 512) code-blocks and max(2^18, samples allowed / 2048) precincts | `sample_limit` | about 2 times at the floor (a 23170x23170 one-tile image in 32x32 code-blocks) | `tests/tile_geometry_cap.rs`, `tests/tile_geometry_alloc.rs` |
| [Tier-2 steps](#the-tier-2-work-bound) | max(2^24, 32 × the tiles' data bytes) | `packet_work_limit` | about 7.8 times (largest share 12.8%) | `tests/work_bound.rs`, `src/tier2/work_bound_tests.rs` |
| [Tier-1 sample-passes](#the-tier-1-work-bound) | max(2^26, 2^15 × the tiles' data bytes) | `code_block_work_limit` | about 2.35 times | `tests/work_limit.rs`, `src/tier1/work_bound_tests.rs` |

The encoder figures come from the committed fixtures, the Part 4 corpus, and
the Sentinel-2, GDAL and OpenJPEG test files named in each section. Each
section also lists the valid files its bound refuses. A fourth cost, resolving
tile headers, was removed by making the parse cheaper rather than by adding a
cap ([Tile header cost](#tile-header-cost)).

A tile may hold one code-block for each 512 samples the sample limit allows,
and one precinct for each 2048, and at least 2^20 code-blocks and 2^18
precincts. At the 2^29 floor of the default limit the two rules meet, so a
file of up to 64 MiB has the caps of 2^20 and 2^18; past that they grow with
the input as the sample limit does, and `SampleLimit::Raised(n)` and
`SampleLimit::AtMost(n)` on `sample_limit` set them too. A tile past a cap is
refused with `Limit` of kind `TileCodeBlocks` or `TilePrecincts`, which
`raised_for` raises through `sample_limit`
([Code-blocks and precincts per tile](#code-blocks-and-precincts-per-tile)).
Where the sample limit that would admit the tile is past what the target
can address, the kind is `AddressSpace` instead, with nothing to retry with
and a `refused_at` whose amount and unit are the count that is past the
address space, the code-blocks or the precincts. On a 32-bit target, where that
is 2^29 - 1 samples, every tile past a cap is refused so.

A few fixed guards also return `Limit`, and no option lifts them: 32 POC
progression volumes, 30 coded bit-planes per code-block, and an image too
large for the target to address, under any sample limit (so is a tile whose
code-blocks or precincts need a sample limit past what it can address). Their
`retry_with()` is `None`, and `LimitKind::is_adjustable()` is false.

The caps count work, not time: samples, packet-walk steps and code-block
sample-passes, each defined below. The times on this page were measured on
release builds when each cap was set, before the 0.4.0 speed-ups to tier 1, the
wavelet, tier 2 and dequantization (#314, #315, #319 to #322 and #324), so the
decoder is now faster than some of them show. Where a table has "Before #N"
and "After #N" columns, they give this decoder's times on either side of that
change, measured then.

## The sample limit

The decode holds every component in its own plane, so what it allocates
grows with the sum of the component areas, not with the file. A file of a
few hundred bytes can declare a 65536x65536 image, 16 GiB of `i32`
samples. The decode counts the samples of every output channel, at the
resolution reduction asked for, from SIZ and the JP2 boxes alone, and
refuses an image of more samples than the limit with `Limit` before it
reads a tile. The limit is 2^29 samples (2 GiB as `i32`), or 8 samples per
byte of input when that is more (see
[The limit grows with the input](#the-limit-grows-with-the-input)).
The image area counted is SIZ's `(Xsiz − XOsiz)·(Ysiz − YOsiz)`, wherever
on the reference grid the origin sits. The count covers the codestream's
components, a palette's expanded
channels, and the channels sRGB output adds (sYCC chroma replicated to the
luma grid, a gray channel a monochrome profile maps to R, G and B).
`read_header_with` makes the same sample check, so it refuses the sample
count as the decode would. It checks the tile caps below only where the main
header shows them (see [Code-blocks and precincts per
tile](#code-blocks-and-precincts-per-tile)).

Under a window or a tile (`DecodeOptions::region`), the count is the
samples of the tiles the decode reads, in every component, at the reduction.
Those tiles cover the returned area, so the output planes fit inside the
count. Each tile read is reconstructed whole, one tile at a time, in buffers
sized by the tile, so the count bounds those too. And the packet walk builds
every component's code-block geometry in each tile read, which the count
bounds as the next sections rely on. A palette's expanded channels and the
channels sRGB output adds are counted over the returned area only. So the
sample buffers peak within the same multiple of the limit as for a whole
decode. The parse of the tile-parts is not counted. It keeps about 720
bytes for each tile that has a tile-part, read or not, plus about 20 bytes
for each further tile-part of a tile, and 2 bytes for each tile the SIZ grid
declares. A tile-part takes at least 14 bytes of input, so this is at most
about 52 times the input plus 128 KiB. A file of 65535 tiles, each in one
15-byte tile-part, peaks at 47 MB, and one that declares 65535 tiles and
carries one tile-part peaks at 132 KB, strict or not, however long that
tile-part is (`tests/tile_record_alloc.rs`). A file whose whole image is
over the limit now gets that far under a window. A 256x256 window of a
32769x16385 image in 4096x4096 tiles fits the default,
while a window of one 23171x23171 tile counts the whole tile. A
`DecodeOptions::components` subset does not lower the count, as the walk
still builds the geometry of the components it leaves out; under a window it
counts every component of the tiles read.

OpenJPEG has no such limit: it allocates what the header declares and fails
only when the allocation does.

`DecodeOptions::sample_limit` raises the limit (`SampleLimit::Raised(n)`,
n times the default for the same input), lifts it
(`SampleLimit::Unlimited`), or sets a fixed ceiling (`SampleLimit::AtMost(n)`,
see [A fixed ceiling](#a-fixed-ceiling)). Under the first two the refusal
names the option and the smallest `Raised` factor that admits the file. Even
`Unlimited` refuses an image whose 4-byte samples would pass `isize::MAX`
bytes, so the buffer sizes cannot overflow `usize`, on 32-bit targets
included. Below that, under `Unlimited`, an allocation the system cannot
satisfy aborts the process.

The default admits a Sentinel-2 true-color image (10980x10980 in three
components, 361.7 M samples) and RGB images up to about 179 MP, and a reduced
decode of a larger image when the reduced image fits: GDAL's
`single_block_32769_16385.jp2` (537 M samples) decodes at reduction 3
(4097x2049), bit-exact against `opj_decompress -r 3` (#281, 2026-11-12).
Measured on a release build against `opj_decompress` 2.5.0 (wall time on a
shared, loaded machine; peak resident memory from `/usr/bin/time -v`):

| File | Decode | Time | Peak RSS | OpenJPEG time | OpenJPEG peak RSS |
| ---- | ------ | ---- | -------- | ------------- | ----------------- |
| `T31UDQ_20240105T105339_AOT_10m.jp2`, 10980x10980, 690 KB | full, bit-exact | 4.2 to 4.6 s | 470 MiB | 3.6 to 4.4 s | 471 MiB |
| the same | reduction 2 (2745x2745) | 0.78 s | 32 MiB | | 36 MiB |
| `single_block_32769_16385.jp2` | reduction 3, bit-exact | 1.05 s | 86 MiB | 0.25 s | 92 MiB |
| `T31UDQ_20220811T105631_TCI.jp2`, 10980x10980x3, 125 MB, 256x256 tiles | full, bit-exact | 26.8 s | 1.47 GiB | 22.9 s | 1.38 GiB |
| a lossless 23170x23170 one-tile 5/3 image of 5 levels, 286 MiB (536.8 M samples) | full | 83.5 s | 2.90 GiB | 53.0 s | 2.34 GiB |

The TCI is the one the default refused at 2^28 (#436). It is the 10 m true-color
image of Sentinel-2 tile 31UDQ, sensed 2022-08-11 (public bucket
`gcp-public-data-sentinel-2`); all three planes match `opj_decompress`
sample for sample. The TCI times are wall time from `/usr/bin/time` of one
run each, on a machine at load 14 to 20, so they are loose; OpenJPEG ran
under `MemoryMax=16G`. The last row is the largest square one-tile image
the 2^29 floor admits, made by `opj_compress -n 5` from a pseudo-random
gradient; it is where the 1.35 times below stops being
an extrapolation.

The peak is about 1.0 times the 4-byte output for the Sentinel-2 band (460
MiB of samples), and about 1.1 times for the TCI (1.35 GiB of samples, 119 MiB
of input in memory). It is about 1.35 times for one square tile of one
component (see the table in `src/samples.rs`), so at the 2^29 floor a square
tile peaks at about 2.7 GiB, plus the input: 2.9 GiB measured in the last row
above. A tall, narrow tile peaks
higher: about 1.5 to 1.7 times when it is 8 to 1024 samples wide, and about
2.6 times when it is one sample wide (at 2^24 samples, 3 levels). The
multiple grows with the wavelet levels, as the code-blocks' fixed overhead
is a larger share of it: 2.7 at 5 levels and 3.2 at 8.
While a palette expands the peak is about twice the output. Tests:
`tests/sample_limit.rs` and `tests/sample_limit_alloc.rs`.

### The limit grows with the input

The default limit for an input of `B` bytes is

    max(2^29, 8 × B) samples

so it is 2^29 up to 64 MiB of input, and grows by 8 samples per byte past
that, just as the two work bounds grow with the tiles' data. `B` is every byte
the decode is given: a JP2 file's boxes count, and so do bytes after the
codestream. `read_header_with` counts the same bytes, so it still refuses
what the decode would. Each refine of an `IncrementalDecoder` is held to the
limit of the bytes fed so far, as a one-shot decode of them would be, so a
refusal there is a wait, not an error (see
[incremental-decoding.md](incremental-decoding.md)).

A small file is held to the floor, 2^29 samples: a file of 100 bytes cannot
ask for more. A large file may ask for at most 32 bytes of `i32` output per
byte of input. The large valid files measured hold far fewer samples per
byte: the Sentinel-2 TCI about 2.9, the lossless 23170x23170 one-tile file
about 1.8, and the one below about 2.3, so 8 is about 2.7 times the most
seen. A file over the floor that holds more than 8 samples per byte, such as
a large image of flat color, still needs a raised limit.

`SampleLimit::Raised(n)` is n times the default for the same input: n times
2^29 up to 64 MiB, and 8·n samples per byte past it. A factor never allows
less than `Default`, and a larger factor never allows less than a smaller
one. The factor a refusal names is still the smallest that admits the
count, as it divides by the default of the same input. No limit, not even
`SampleLimit::Unlimited` and whatever the input size, goes past the samples
the target can address. On a 32-bit target that is 2^29 − 1, one below the
floor.

The table gives the worst-case peak for a file of each size, from the multiples
above: about 1.35 times the output for a square tile, and up to about 3.2 times
for a tile one sample wide, plus the input. The 100 MB figures quoted in the
other docs come from this table and include the input.

| Input | Default limit | Output (`i32`) | Peak, square tile | Peak, one sample wide |
| ----- | ------------- | -------------- | ----------------- | --------------------- |
| 100 bytes | 2^29 | 2 GiB | about 2.7 GiB | about 6.4 GiB |
| 1 MB | 2^29 | 2 GiB | about 2.7 GiB | about 6.4 GiB |
| 100 MB | 8 × 10^8 | 3.0 GiB | about 4.1 GiB | about 9.6 GiB |
| 1 GB | 8 × 10^9 | 30 GiB | about 41 GiB | about 96 GiB |

Past 64 MiB of input that is about 43 bytes of peak memory per byte of input
for a square tile, and up to about 102 for a tile one sample wide. The
figures past the floor are scaled from the measured multiples, not measured.
They are for a file whose peak is its samples. A file that spends its bytes
on codeword segments peaks past 43 with square tiles, but stays under about
102: see [Segment records](#segment-records), where the records take up to
about 65 bytes of heap per byte of input and a 96 MB file peaks at about 77
bytes per byte resident.
A tiled image peaks lower, as each tile is reconstructed in turn, and a
one-tile image is also held to the code-blocks and precincts a tile allows
([Code-blocks and precincts per tile](#code-blocks-and-precincts-per-tile)),
which grow with the limit. JP2 metadata boxes add up to about 3.2 bytes for
each byte of them, the first `rreq` about 4.6 MiB more and a palette about 1
MiB more (see [JP2 box
records](#jp2-box-records)). An
`IncrementalDecoder` can hold one decode's peak plus the packet walks it
keeps, at most twice the image's samples plus twice the walk of the largest
tile walked so far, plus up to twice the bytes fed.

Measured on a release build, a lossless 23171x23171 one-tile 5/3 image of 5
levels (536.9 M samples, just over 2^29; 234 MB, from `opj_compress -n 5`
on a gradient with noise), against `opj_decompress` 2.5.0:

| Decoder | Result | Time | Peak RSS |
| ------- | ------ | ---- | -------- |
| this one, before #437 (2^29 for any input) | `Limit`, `Raised(2)` | 0.1 s | 225 MiB (the input) |
| this one, after #437 | decodes, bit-exact | 37.5 s | 2.84 GiB |
| `opj_decompress` | decodes | 30.9 s | 2.28 GiB |

Padding raises the limit too, even in a conformant file decoded with `strict`
on: `COM` segments, a JP2 `xml ` box and bytes after `EOC` all count. The bytes
counted are the bytes in memory, not on the wire, and padding compresses well:
67 MB of zeros gzips to 65 KB. So a service should bound the input size it
accepts, measured after any decompression. Past 64 MiB the worst-case peak is
about 102 times that size, plus up to about 3.2 bytes for each byte of JP2
metadata boxes, about 4.6 MiB more for the first `rreq`, about 1 MiB more for
a palette, and, for an
`IncrementalDecoder`, one decode's peak plus the
packet walks it keeps and the bytes fed (see below). A one-tile 1 x 2^30
image needs 128 MiB of input to fit the default. Measured: with 128 MiB of zeros
after `EOC` (134,283,241 bytes) it decodes at the defaults (`strict` on) in 23.5
s with a peak RSS of 8.30 GiB, and at 134,065,513 bytes it is refused, naming
`Raised(2)`. Time grows with the padding too. The work bounds count only tile
data, but the inverse DWT and the output scale with the sample limit, which
padding raises: about 175 ns per byte of padding, measured.

### A fixed ceiling

`SampleLimit::AtMost(n)` sets the sample limit to `n` samples, whatever the
input's length, so padding cannot raise it. It is not a factor of the default:
`n` is the limit for a file of 100 bytes and for one of 1 GB alike, and only
the samples the target can address cap it. It holds every count the default
does: every component of the tiles read (a 16x16 window of one 23171x23171 tile
counts 536.9 M samples), a palette's expanded channels, and the channels sRGB
output adds. `read_header_with` with the same options refuses the sample count
as the decode would, before any tile is read, and the tile caps where the main
header shows them.

The output is then at most `4·n` bytes, and the sample buffers peak at no more
than about 3.2 times that, from the measurements above (a square tile measured
1.35, resident; the allocated bytes measure 2.0 for a square tile and up to
about 2.3 for a tile one or two samples wide). Other memory is on top: the
input itself, and the parse of the tile-parts, which keeps a record for each
tile the input carries, at most about 52 times the input plus 128 KiB (see
[The sample limit](#the-sample-limit)). `AtMost(2^26)` is 256 MiB of output
and sample buffers of at most about 820 MiB, plus the input and its tile
records. So bound the input's size under `AtMost` too, as the decode holds
the input. The code-blocks and precincts a tile may hold are set from `n` as
well, at least 2^20 and 2^18 (see [Code-blocks and precincts per
tile](#code-blocks-and-precincts-per-tile)). Past 2^29 their bookkeeping adds
at most about a third of the `4·n` bytes; below it, the floors are what a
tile may hold, and they do not shrink with `n`. One tile's records then add
up to about 0.8 GiB whatever `n` is (an estimate: 2^20 code-blocks x 560
bytes + 2^18 precincts x 750 bytes, from the peaks in [Figures for a decode
service](#figures-for-a-decode-service)). So below about 2^26 the records, not
the samples, set the peak. The figure to plan on is 3.2 x 4n for the samples,
plus about 0.8 GiB for one tile's records, plus up to about 65 bytes for each
byte of input for [segment records](#segment-records), plus up to about 3.2
bytes for each byte of JP2 metadata boxes, about 4.6 MiB more for the
first `rreq` and about 1 MiB more for a palette ([JP2 box
records](#jp2-box-records)), plus the input. The
measured peaks against `n` are in that section. An
`IncrementalDecoder` can hold one decode's peak plus the packet walks it
keeps, at most twice the image's samples plus twice the walk of the largest
tile walked so far, plus up to twice the bytes fed. What to
set around a decode besides the ceiling (the input size, a timeout, memory for
each concurrent decode) is in [Running a decode
service](../SECURITY.md#running-a-decode-service).

A refusal under `AtMost(n)` has kind `Samples` (or `TileCodeBlocks` or
`TilePrecincts`, for a tile's geometry) and names the ceiling and the count.
It gives no retry (`retry_with` is `None`, so `raised_for` is `None`): the
caller set the ceiling. In an `IncrementalDecoder` a refusal of the image
is an error, not a wait, as more bytes do not raise it. A tile's refusal
waits as `Waiting::Held` until the bytes fed reach the `EOC`, and in a
JP2 file until `finish`, as a later fault comes before it in the decode;
the refine that waits does not build the tile. A refusal from a later tile while
a refine counts the code-block work ends the count as `Waiting::BoundSpent` (see
[Incremental decoding](incremental-decoding.md)). `AtMost(0)`, and `AtMost` on
`packet_work_limit` or `code_block_work_limit`, is `InvalidOptions`.

### Figures for a decode service

The [operator recipe](../SECURITY.md#running-a-decode-service) quotes these.
Each was measured on a release build, by timing `decode_with` or as
`/usr/bin/time` reports the peak resident set, unless it says estimated.

**The palettized file.** `tests/sample_limit.rs` builds it:
`many_tiles_of_empty_packets(8, 512, 31)` (31 components of 4096 x 4096 in 64
tiles of 512, six levels, an empty packet each) in a JP2 file whose `pclr` and
`cmap` map component 0 to one channel (`palette_jp2`). It is 15,069 bytes. The
header lists one channel of 2^24 samples. The decode at the defaults holds
31 x 2^24 samples and took 6.5 s with a peak of 2.03 GiB (2,130,788 KiB) in a
standalone program, and 2.07 GiB under the test harness. Reproduce it with
`/usr/bin/time -v cargo test --release --test sample_limit -- --ignored
the_palettized_file_decodes_every_component` and read "Maximum resident set
size". `AtMost(2^28)` refuses it in well under a millisecond: "a decode of 31
components needs 520093696 samples". The test
`at_most_holds_the_codestream_and_the_palette_expansion` asserts the refusal on
the same header, cut before its tile data.

**The peak under `AtMost(n)`.** Each file was decoded once with
`DecodeOptions::default().with_sample_limit(SampleLimit::AtMost(n))` in a
release build, `strict` on, and the peak is `/usr/bin/time -v`'s "Maximum
resident set size". The `t1bomb` files come from
`scripts/gen-tier1-work-bound-fixtures.py` (`t1bomb(size, cb, passes)` with
the arguments in the table, `cb` the log2 of the code-block side), decoded
with `decode_the_file_in_peak_file` as in [Segment
records](#segment-records). The 2^20
row is `at_most_2_to_the_20_peaks_on_the_tile_caps` in
`tests/sample_limit.rs`, which asserts the file and decodes it: reproduce it
with `/usr/bin/time -v cargo test --release --test sample_limit -- --ignored
at_most_2_to_the_20_peaks_on_the_tile_caps` (238,784 KiB with the harness).
The 2^18 row is a 512 x 512 tile in 1 x 1 precincts of empty packets, from the
same builder.

| `AtMost(n)` | 3.2 x 4n | File | Measured peak |
| ----------- | -------- | ---- | ------------- |
| 2^18 | 3.2 MiB | 512 x 512, 1 x 1 precincts, 262,226 bytes | 81 MiB |
| 2^20 | 13 MiB | 1024 x 1022, 2 x 2 precincts, 261,719 bytes | 233 MiB |
| 2^22 | 51 MiB | `t1bomb(2048, 2, 1)`, 513,720 bytes | 105 MiB |
| 2^24 | 205 MiB | `t1bomb(4096, 2, 1)`, 2,054,638 bytes | 429 MiB |
| 2^26 | 820 MiB | `t1bomb(8192, 3, 1)`, 2,054,638 bytes | 621 MiB |

Every file decoded. Past about 2^26 the sample buffers dominate. The 0.8 GiB
planning term is an estimate. The 2^24 row gives the cost of a code-block: its
sample buffers of a square tile are about 1.35 x 4n = 86 MiB, which leaves
(429 - 86) MiB over about 2^20 code-blocks, about 340 bytes each of
resident memory. On the heap alone the same file is 241 bytes a code-block
over the output (see [Code-blocks and precincts per
tile](#code-blocks-and-precincts-per-tile)). The 0.8 GiB estimate uses 560,
which is above both, so it is on the high side. The 2^20 row holds 261,632
precincts and about 800,000 code-blocks, nearly both caps, and peaks at 233 MiB,
so the two caps together have not been shown to reach the estimate; the precinct
figure of 750 bytes is from #583's probes and is not isolated here.

### JP2 box records

The JP2 box walk keeps a 24-byte record (a type and a slice or range of the
input) for each top-level box before the codestream that the metadata reports
(`xml `, `uuid`, `jp2i`, `uinf`, `asoc` and the first `rreq`), for each `jp2h` child it
reads (`colr`, `bpcc`, `pclr`, `cmap`, `cdef`, `res `) and each box of those
types but `res ` misplaced at the top level after `jp2h`, and for each box after
the codestream that the metadata reports (the same types as before it, `uuid`
only from 16 bytes of payload) or that OpenJPEG's walk there reads (`jP  `,
`ftyp`, `jp2h`, `colr`, `bpcc`, `pclr`, `cmap` and `cdef`). Other boxes, before
or after the codestream, are stepped over without a record: 16 MiB of 8-byte
unknown boxes after the `jp2c` peaks at the baseline. The records are let go
before any tile is read, but for those of the header boxes before the
codestream, which an `IncrementalDecoder` keeps (see below).

The image's metadata keeps an entry for each `xml `, `uuid`, `jp2i`, `uinf`
and `colr` box, through the decode and after it, with a copy of its payload (a
`Payload`): 24 bytes for an `xml ` or `jp2i` box, 32 for a `colr`, 40 for a
`uuid` and 56 for a `uinf`, in lists of blocks of 64 entries. A payload of up
to 15 bytes is held in the entry. The longer ones up to 4 KiB that a read
copies go in one allocation, behind one 16-byte header (8 on a 32-bit target),
and a longer one has its own. So a box costs its entry and the bytes of its
payload past 15, and the smallest box costs the most for its size: an 8-byte
`xml ` box (no payload) holds 24 bytes, 3.0 bytes for each byte of the box, a
9-byte one 2.7, an 11-byte `colr` (its three header fields alone) 2.9, a
25-byte `uuid` 1.6. With the lists' blocks, the metadata holds up to about 3.2
bytes for each byte of these boxes. An ICC profile is held once, by the `colr`
entry and the color space that share it. These sizes are those of a 64-bit
target. On a 32-bit one a `Payload` and an `xml ` or `jp2i` entry are 20
bytes, a `colr` 24, and a `uuid` or `uinf` 36, so a box costs as much or less.

The first `rreq` is one box that can cost more for its size. Its masks
are `Payload`s, held as the payloads above, and its features are entries in
two lists: 32 bytes for a standard feature, which takes 2 bytes of the box
and its mask, and 40 for a vendor feature, which takes 16 and its mask (24
and 36 on a 32-bit target). A box of standard features with masks of no
bytes holds 16 bytes for each byte of it. But only the first `rreq` is read,
and it has at most 65535 features of each kind, so its entries hold at most
about 4.6 MiB, whatever its size; its masks of over 15 bytes count as
payload bytes. So the metadata holds up to about 3.2 bytes for each byte of
metadata boxes, and about 4.6 MiB more for the first `rreq`. The box is read
once, in the pass that keeps what it builds: the pass before it only checks
the box, and walks it again only for masks long enough to share an
allocation, so the box peaks at what it holds.

The `xml ` boxes inside the top-level `asoc` boxes are the other entries
whose number is capped rather than tied to their bytes. Each is a 64-byte
entry and a list of the labels above it, at most 8 `Payload`s behind a
16-byte header (24 and 20 bytes less on a 32-bit target), so up to about 270
bytes an entry. Only the first 4096 are kept, so they hold at most about 1.1
MiB, whatever the boxes' size, plus their payload bytes and each label's
bytes once, which count as payload bytes: a label shared by many entries is
copied once. The walk of an `asoc` enters at most 8 levels, keeps only the
label path, and steps over each box once. What it leaves out (an `asoc`
deeper than that, a child that does not fit, an `xml ` past the first 4096,
an `asoc` of length 0 at the end of the file)
is counted in `AsocXml::left_out` and costs nothing more.

While the boxes are read, the walk's record of 24 bytes a box, in a list
that grows by doubling, comes on top, and the lists are built as the
records are read, so the boxes peak at up to about 8 bytes for each byte of
them, measured. A `jp2c` box longer than its codestream makes two walks,
one from the codestream's end and one from the `jp2c` box's end, so the
boxes past the `jp2c` box are stepped over twice. Their records are not
doubled: the first walk keeps only the boxes OpenJPEG reads and the second
only those the metadata reports, and a box of either kind is kept once.

Measured on `tests/fixtures/jp2_sycc_422_even.jp2` (390 bytes) with 16 MiB of
boxes added, all of one shape. Each file was decoded once by a release program
that reads it and calls `decode`. The peak is `/usr/bin/time -v`'s peak
resident set. "Held" is the program's resident set after `decode` returns,
less its resident set before, so it leaves out the input, which the peak
includes. The zeros row is the baseline. "Before #769" is the same program
built on the parent commit, when each payload was a `Vec<u8>` (24 bytes) and
the color space held its own copy of an ICC profile; the 1-minute load was
about 2, and 1 to 9 for the "now" columns. The rows of boxes after the
`jp2c` were measured again on the current tree, at a load of 5 to 6, and the
`colr` rows inside `jp2h` once more after #780 made the `colr` list a
`MetadataList`, at a load of about 1. All figures are in MiB.

| Padding (box size) | Peak before #678 | Peak before #769 | Peak now | Held before #769 | Held now |
| ------------------ | ---------------- | ---------------- | -------- | ---------------- | -------- |
| zeros after the `jp2c` box | 18.5 | 18.6 | 18.6 | 0.6 | 0.7 |
| `xml ` after `jp2c` (8 bytes, empty) | 162.6 | 114.6 | 116.3 | 48.8 | 50.5 |
| `xml ` after `jp2c` (9 bytes) | 203.4 | 160.6 | 105.4 | 100.1 | 45.0 |
| `xml ` after `jp2c` (24 bytes) | | 71.7 | 62.1 | 38.0 | 28.1 |
| `xml ` after a `jp2c` holding an 8-byte box after `EOC` (9 bytes) | 203.3 | 160.7 | 105.5 | 100.2 | 45.0 |
| `xml ` inside a `jp2c` that runs past `EOC` (9 bytes) | | | 18.7 | | 0.7 |
| `colr` after `jp2c` (15 bytes) | | | 44.1 | | 0.8 |
| `colr` after a `jp2c` holding an 8-byte box after `EOC` (15 bytes) | | | 44.0 | | 0.8 |
| `xml ` before `jp2c` (8 bytes, empty) | 114.6 | 114.6 | 116.0 | 48.8 | 50.5 |
| `xml ` before `jp2c` (9 bytes) | 160.7 | 160.6 | 105.5 | 100.1 | 45.0 |
| `jp2i` before `jp2c` (9 bytes) | 160.7 | 160.5 | 105.6 | 100.1 | 45.0 |
| `uuid` before `jp2c` (25 bytes) | | 79.8 | 60.1 | 46.7 | 27.0 |
| unknown before `jp2c` (8 bytes) | 66.5 | 18.5 | 18.5 | 0.5 | 0.6 |
| unknown inside `jp2h` (8 bytes) | 66.6 | 18.5 | 18.5 | 0.5 | 0.7 |
| `colr` inside `jp2h` (11 bytes, empty) | 123.1 | 123.2 | 124.9 | 47.2 | 48.7 |
| `colr` inside `jp2h` (12 bytes) | 157.2 | 157.0 | 116.0 | 85.9 | 44.7 |
| unknown after `jp2c` (8 bytes) | 114.4 | 18.6 | 18.7 | 0.6 | 0.7 |
| unknown after a `jp2c` holding an 8-byte box after `EOC` (8 bytes) | | | 18.7 | | 0.7 |

Over the baseline, the 8-byte `xml ` boxes peak at 6.1 bytes for each byte of
them and hold 3.2 after the decode, the 9-byte ones 5.4 and 2.8, and the
11-byte `colr` boxes 6.6 and 3.0, and the 24-byte `xml ` boxes, whose payloads
share allocations, 2.7 and 1.8, as the arithmetic above gives with the lists'
blocks. An empty box holds a little more than before #769: its entry is 24
bytes either way, and the lists add the header of each block of 64 entries and
the table of blocks, about 0.75 bytes an entry. For the same reason the `colr`
boxes inside `jp2h` peak 1.4 to 1.6 MiB higher and hold 1.2 to 1.3 MiB more
than before #780, about 0.9 bytes an entry, when their entries were in one
`Vec` of the exact size. A box with a payload of a few
bytes holds less, as it takes no heap block of its own. A decode whose peak is
its samples reaches that peak after the walk, so the walk's term does not add
to it, but the metadata's does. The padded `jp2c` rows peak as their
unpadded rows, and the unknown boxes after the `jp2c` at the baseline, so
neither a second set of records nor a record for each box after the
codestream shows in these measurements. The `colr` rows peak at 1.6 bytes for
each byte over the baseline, from the first walk's 24-byte record of each
box, and hold nothing, as the metadata reports no `colr` after the
codestream. The second walk costs only time: 16 MiB of 8-byte unknown boxes
took 0.01 s decoded after the `jp2c` and 0.02 s with the `jp2c` box padded.

The first `rreq` was measured on the same file with one `rreq` added before
the `jp2c` box, of `NSF` = `NVF` = 65535 unless the row says otherwise, by a
release program that reads the file into memory and then calls `decode`, or
feeds it all to an `IncrementalDecoder` and calls `header` once and then 10
more times. The heap columns are the bytes a counting allocator saw over the
call, for each byte of the box: its peak, and what is held after it. The
resident columns are `/usr/bin/time -v`'s peak resident set less that of
the same program on an `rreq` with no features (2.9 MiB), input included, in
MiB. "A later call" is the median time of a `header` call with nothing new
fed. "Before #783" is the same program on the parent commit, when the masks
were `Vec<u8>`s and the features `Vec`s, and the header and the metadata
each held a copy; the 1-minute load was about 3 to 4.

| `rreq` (box size) | Heap peak before #783 | Heap peak now | Heap held before #783 | Heap held now | Resident peak before #783 | Resident peak now | A later call before #783 | A later call now |
| ----------------- | --------------------- | ------------- | --------------------- | ------------- | ------------------------- | ----------------- | ------------------------ | ---------------- |
| `ML` 0 (1.18 MB) | 8.00 | 4.08 | 4.00 | 4.07 | 13.3 | 5.7 | 4.9 ms | 2.3 µs |
| `ML` 1 (1.31 MB) | 7.40 | 3.67 | 3.70 | 3.66 | 18.2 | 5.7 | 25.8 ms | 2.4 µs |
| `ML` 8 (2.23 MB) | 5.18 | 2.16 | 2.59 | 2.15 | 19.0 | 6.7 | 28.9 ms | 2.3 µs |
| `ML` 0, `NVF` = 0 (131 KB) | 32.0 | 16.4 | 16.0 | 16.3 | 6.0 | 2.1 | 1.0 ms | 2.2 µs |

The box is now built once and held once: it peaks at what it holds, about
4.6 MiB at most for the 131,070 entries, where it peaked at twice that.
Over the same baseline it held 11 to 16 MiB resident after `decode` before,
as the copies let go stayed with the allocator, and holds 2.7 to 3.7 now.
Each later `header` call held a copy of the whole box, 4.0, 3.7 and 2.6
bytes of heap for each byte of it in the three full rows, and now allocates
1160 bytes and shares the box. The `ML` 1 and `ML` 8 masks are held in their
entries, so they hold less than the `ML` 0 box for each byte of it; the
lists' blocks add the 0.07 the `ML` 0 rows hold over 4.0.

The `ftyp`, `pclr`, `cmap` and `cdef` boxes are read once too, and the
`uinf` UUIDs, as the first `rreq` is: a read of the file checks them
without building anything, and builds the metadata's copy once, and an
`IncrementalDecoder` keeps that copy in `jp2::Lists` from the first call
that finds the `jp2c` box, as the boxes before it are then fixed. An `ftyp`
holds 4 bytes for each code of 4 bytes, and a `cdef` 10 bytes for each entry
of 6, so both stay under the 3.2 above. A palette holds an `i32` for each
entry of each column, 4 bytes for each byte of an 8-bit column, but has at
most 1024 entries of 255 columns, so it holds at most about 1 MiB, whatever
its box. What a header builds for each read is what depends on the
options: entries for each output channel, in its `components`, `channels`
and `channel_mapping`, 20 to 26 bytes a channel. A file has at most 16384
output channels, one for each component when it has no palette, where a
header holds 320 KiB of them; a palette's 255 columns take 6.5 KB.

These were measured as the `rreq` was, on the same file with an `ftyp` of
4 MiB, or with a `cdef` of 65535 entries or a `pclr` of 1024 entries by 255
8-bit columns and its `cmap` added to the `jp2h` box. The heap columns are
in bytes for each byte the boxes add to the file, from a `decode` call. The
resident column is `/usr/bin/time -v`'s peak resident set of that decode
less that of the file alone (2.9 MiB), input included, in MiB. "A later
call" is the median time of a `header` call with nothing new fed, and what
it allocated. "Before #786" is the same program on the parent commit, when
the checks and the metadata each read a copy of these boxes and each
`header` call read them again. The 1-minute load was about 13.

| Box (bytes added) | Heap peak before #786 | Heap peak now | Heap held before #786 | Heap held now | Resident peak before #786 | Resident peak now | A later call before #786 | A later call now |
| ----------------- | --------------------- | ------------- | --------------------- | ------------- | ------------------------- | ----------------- | ------------------------ | ---------------- |
| `ftyp` (4.19 MB) | 2.00 | 1.16 | 1.00 | 1.16 | 11.8 | 8.7 | 4.9 ms, 8.4 MB | 0.48 ms, 1092 bytes |
| `cdef` (393 KB) | 3.36 | 1.80 | 1.67 | 1.77 | 2.1 | 0.9 | 0.95 ms, 2.4 MB | 0.50 ms, 1247 bytes |
| `pclr` and `cmap` (262 KB) | 8.24 | 4.26 | 4.25 | 4.25 | 2.2 | 1.2 | 1.6 ms, 3.2 MB | 24 µs, 16 KB |

Each box now peaks at what it holds. The `ftyp` holds a little more than
before, as its codes are in a `MetadataList` (1.16 bytes a byte where a `Vec`
held 1.00), and the `cdef` a little more for the same reason, so that a later
header shares them. A later call then still checked the boxes before the
codestream, which is the 0.5 ms of the `ftyp` and `cdef` rows; it holds 68
to 80 bytes of its own for them, and for the 255 channels of the palette
6.6 KB, the entries built for the options.

An `IncrementalDecoder` keeps what the boxes before the codestream built
from the first call that finds the `jp2c` box, for as long as that box
starts at the same place (`jp2::Walks::before`). While the codestream's end
is not yet fed, the walk of the boxes after it starts again on each call,
as the bytes it last read as boxes are now codestream; it starts from these
lists, which it shares, and reads only the boxes after the codestream. The
first call that finds the `jp2c` box walks the boxes before it, and the walks
keep what it read of them, or the fault it found there, in 184 bytes
(`jp2::Walks::walked`): the `ftyp` and `ihdr` fields, what it read of the
`colr` boxes and how many boxes the metadata reports. A later call takes that
and walks none of those boxes again. The first call also keeps a 24-byte
record (12 on a 32-bit target) for each header box (`bpcc`, `pclr`, `cmap`,
`cdef`) in or after `jp2h`, and for each `res ` in it, in blocks of 64
(`jp2::Walks::header`): a type and a range of the input, which borrows nothing.
A child of another type, such as `free`, gets none, and neither does a `colr`:
the walk reads each `colr` as it meets it, and the `colr` list in
`jp2::Walks::before` is the one copy kept. A later call shares these records
instead of making new ones, and goes over them, about 0.5 ns each, but walks no
box before the codestream and checks none of the contents again. The first call
walks them at about 8 ns and nothing allocated for each box at the top level,
as `read_header` does. The decoder holds the records for as long as the walks:
24 bytes a record, at most 64 more for each block of 64 (its 16-byte header and
up to two 24-byte slots of the table of blocks), and 128 bytes more, so at most
3.2 bytes for each byte of those boxes plus 128 bytes (an empty `res ` is 8
bytes). A full block never moves or grows, so no record is held twice, and the
list needs no shrinking: 100000 `bpcc` children keep 2.47 MB, 2.75 bytes for
each byte of them, and their first call peaks at 2.48 MB. A `colr` is held once,
as its 32-byte entry in the `colr` list: 1M 11-byte `colr` boxes, inside `jp2h`
or misplaced after it, keep 2.97 bytes for each byte of them, 15-byte ones 2.18,
and 9-byte `bpcc` children 2.74 (`tests/header_kept_bound_alloc.rs`). The
first call records each `colr` for the length of the call, to build the list,
so it peaks at 5.21 for the 11-byte boxes, as `read_header` does. A list of
records grows its first block as a `Vec` does, so a file with a few header
boxes allocates room for those, not a block of 64. While the bytes fed end
before the codestream's `SOC` is whole, a repeat call on the same bytes gives
the last call's answer without walking the boxes again, and allocates under
1 KiB (`tests/header_codestream_unstarted_alloc.rs`). Under
`ColorOutput::Srgb`, the decoder also keeps what the plan read of an ICC
profile and the transform it built (`jp2::IccMemo`), at most three transforms
of 50 to 400 KB, so a later call builds none of them again.

These were measured with the same program, on more shapes: the base file
alone; with 100000 empty `xml ` boxes or 100000 empty `free` boxes before
the `jp2c` box; with 50000 `colr` children of `METH` 3, which no reader
uses, in its `jp2h`; a file of 16384 components of 1 x 1 and no palette;
and the file of `tests/header_boxes_alloc.rs` with 3 and with 255 palette
columns (4.8 and 5.0 MB of boxes, among them 200 small `uuid` and 200 small
`uinf` boxes). "Later call" is a `header` call with nothing new fed: its
median time, what it allocated, and what the header it returns holds. The
streaming column is the same file with an 8 MiB tile-part fed 4 KiB at a
time, over 200 calls: the time and the allocation of a call, and what the
200 headers held hold together with the room the bytes fed grow into.
"Before #786" is the parent commit, and "first #786 head" the change before
it kept the lists across a walk that starts again. The 1-minute load was
about 1.

| File | Later call before #786 | Later call, first #786 head | Later call after #786 | Header holds before #786 | Header holds now |
| ---- | ---------------------- | --------------------------- | -------------- | ------------------------ | ---------------- |
| base (390 bytes) | 2.1 µs, 1172 bytes | 1.9 µs, 1092 bytes | 1.7 µs, 1052 bytes | 72 | 68 |
| 100000 `xml ` (800 KB) | 6.4 ms, 7.1 MB | 6.6 ms, 7.1 MB | 0.89 ms, 1052 bytes | 72 | 68 |
| 100000 `free` (800 KB) | 6.1 ms, 801 KB | 6.2 ms, 801 KB | 0.81 ms, 1052 bytes | 72 | 68 |
| 50000 `colr` children (550 KB) | 3.3 ms, 5.6 MB | 3.4 ms, 5.6 MB | 0.64 ms, 5.2 MB | 72 | 68 |
| 16384 components | 1.9 ms, 2.4 MB | 1.5 ms, 2.0 MB | 1.5 ms, 2.0 MB | 327684 | 327680 |
| header boxes, 3 columns | 1.8 ms, 4.5 MB | 0.37 ms, 29 KB | 0.34 ms, 1304 bytes | 1716318 | 98 |
| header boxes, 255 columns | 2.8 ms, 7.7 MB | 0.39 ms, 58 KB | 0.36 ms, 31 KB | 2755566 | 6650 |

Since #789 a later call makes no record of a header box, and since #788 it
neither parses nor hashes the main header again. These were measured the
same way, on the base file with each shape added, at a 1-minute load of
about 1; the header holds what it did. "Before #789" is #786's merge
(ad5db35), and "after #789" its merge (20642cd), measured again with #788
on the same program. The time is that of the walk that checks the boxes,
which all three ran.

| File | Later call before #789 | Later call after #789 | Later call now |
| ---- | ---------------------- | --------------------- | -------------- |
| base (390 bytes) | 1.5 µs, 1052 bytes | 1.5 µs, 892 bytes | 0.96 µs, 104 bytes |
| 50000 `colr` children (550 KB) | 0.63 ms, 5.2 MB (3.1 MB peak) | 0.50 ms, 892 bytes | 0.58 ms, 104 bytes |
| 100000 `bpcc` children (1.1 MB) | 1.10 ms, 6.3 MB (4.7 MB peak) | 0.92 ms, 892 bytes | 1.08 ms, 104 bytes |
| 100000 `free` children (800 KB) | 0.69 ms, 1052 bytes | 0.69 ms, 892 bytes | 0.69 ms, 104 bytes |
| 100000 `colr` after the `jp2h` (1.5 MB) | 1.54 ms, 10.5 MB (6.3 MB peak) | 1.22 ms, 892 bytes | 1.32 ms, 104 bytes |
| 100000 `jp2h` boxes (4.5 MB) | 3.95 ms, 10.5 MB (6.3 MB peak) | 3.78 ms, 892 bytes | 3.93 ms, 104 bytes |
| 16384 components | 1.5 ms, 2.0 MB | 1.7 ms, 2.0 MB | 0.41 ms, 655 KB |
| header boxes, 3 columns | 1304 bytes | 888 bytes | 296 bytes |
| header boxes, 255 columns | 30536 bytes | 30120 bytes | 29528 bytes |

Of the bytes a later call allocates, 788 were the main header's parse,
which it no longer makes. The walks of the box rows take 0.1 to 0.16 ms
more than at #789's merge on this machine, about 1.5 ns a box, though #788
does not change that walk. That is a code-layout effect of the default
build: with one codegen unit the gap is about 0.3 ns a box, and both trees
walk about 20% slower. The 16384 components take 1.3 ms less.

| Streaming, 200 calls | Before #786 | First #786 head | After #786 |
| -------------------- | ----------- | --------------- | ---------- |
| header boxes, 3 columns | 2.0 ms, 6.5 MB a call; 690 MB held | 2.8 ms, 6.0 MB a call; 733 MB held | 0.34 ms, 1752 bytes a call; 2.5 MB held |
| header boxes, 255 columns | 3.4 ms, 9.6 MB a call; 898 MB held | 3.6 ms, 7.0 MB a call; 941 MB held | 0.36 ms, 31 KB a call; 4.0 MB held |

Since #789 and #788, the most a call allocates after the first header,
counted the way `tests/header_boxes_alloc.rs` counts it, is 296 bytes with 3
columns and 29528 with 255 (888 and 30120 at #789's merge), in 0.37 and
0.38 ms a call; the decoder holds 480 bytes more, the main header's parse.

The 0.81 to 0.89 ms of the 100000 boxes is the walk that checks them, which
took about 6 ms before, as it built a name for each box it read, for an
error it might give. The 16384 components cost the same in every column of
the first table, as the main header was parsed again on each call. Since
#788 the decoder keeps the main header whole, and a call allocates only the
entries for the channels, in the header and the plans (0.41 ms and 655 KB,
in the second table). The 320 KiB a header holds are its entries for the
channels. With 16384 output channels and a `cdef` of 16384 entries a call
allocates at most 2.47 MB, under `Srgb` with all labeled color (2.21 MB when
only 3 are); 1.59 MB under the default `AsCoded` color output, and 655 KB with
raw channels. Under `Srgb` with a `cdef` that labels all
16384 channels as color, each call takes about 1.4 ms (1.3 ms when only 3 are
color, 0.8 ms under `AsCoded`), as the plan reads the `cdef` once for the color
numbers.

A later call walks none of the boxes before the codestream: it takes what
the first call that found the `jp2c` box read of them, or the fault it found
there (`jp2::Walks::walked`). These were measured on a JP2 file of one 4 x 4
tile with an `ihdr` and a `colr` in its `jp2h`, with each shape added, cut 3
bytes before its end, at a 1-minute load of about 1: the median of 21 calls
with nothing new fed, and what the last allocated, against the same call made
to walk the boxes (each allocated 56 bytes). The first call and a
`read_header_with` of the whole file walk every box: 15.4 ms for the 2
million `free` boxes, 4.8 ms for the 100000 `colr` boxes.

| File | A call that walks the boxes | Later call |
| ---- | --------------------------- | ---------- |
| base (139 bytes) | 0.89 µs | 0.88 µs, 56 bytes |
| 100000 `xml ` (800 KB) | 0.84 ms | 2.4 µs, 56 bytes |
| 100000 `free` (800 KB) | 0.76 ms | 2.4 µs, 56 bytes |
| 2 million `free` (16 MB) | 15.4 ms | 2.4 µs, 56 bytes |
| 100000 `bpcc` children (900 KB) | 1.07 ms | 50 µs, 56 bytes |
| 100000 `colr` after the `jp2h` (1.5 MB) | 1.01 ms | 2.4 µs, 56 bytes |
| 99999 more `jp2h` boxes (3.2 MB) | 4.0 ms | 2.4 µs, 56 bytes |

The `bpcc` row goes over the 100000 records the walks keep, about 0.5 ns
each. A file whose boxes before the codestream are at fault gives the error
again the same way: with a 1024-entry `pclr`, a `cmap` too short for it and
100000 empty `xml ` boxes, a repeat call fed 8 to 70 bytes into the `jp2c`
box allocates 328 bytes, where the first walks the boxes and allocates
6.3 MB (`tests/header_box_fault_repeat_alloc.rs`). Fed 8 or 9 bytes into
the `jp2c` box, before the codestream's `SOC` is whole, with 100000 `colr`
or `xml ` boxes before it, a repeat call allocates 68 bytes
(`tests/header_codestream_unstarted_alloc.rs`). For this `jp2::Walks`
holds a 184-byte record once a call has found the `jp2c` box, with one more
error message when the first read of the palette, `cmap` or `cdef` found a
fault. The lists of the boxes the metadata reports before the codestream
are built only once those three pass. A call that ends in an error more
bytes cannot lift, before it reads the metadata, lets go of them: every
later call gives that error again before it reads the metadata. A refusal
of the options or a limit keeps them, as other options or more bytes can
lift it, a fixed limit included (`tests/header_option_flip_alloc.rs`). With
100000 19-byte `xml ` boxes before the codestream, the decoder keeps after
such an error (`tests/header_box_fault_kept_alloc.rs`):

| Fault | Kept |
| ----- | ---- |
| A `cmap` too short for its palette | 2824 bytes |
| A `SIZ` of no component | 2822 bytes |
| A 2-byte `colr` after the codestream | 3352 bytes |
| The same, fed after a call on the bytes before it | 3352 bytes |
| A `bpcc` of the wrong length after the codestream, fed the same way | 3336 bytes |

A repeat call allocates 180 to 564 bytes for these. A one-shot
`read_header_with` builds the lists only when it reads the metadata, so one
that fails before it walks the boxes and allocates 6.3 MB for the file with
a `SIZ` of no component. The lists stay kept after a fault found once the
metadata is read, such as one of the tile-parts or a limit checked after
it, and after a fault once boxes after the codestream are in the lists, as a
later call reads on from them.

### Segment records

The caps count code-blocks, not codeword segments. With the code-block style
`termall` (0x04) each coding pass is its own segment, and a file can code a
segment of no bytes in about 3 header bits, since `Lblock` is at least 3; a
segment of one byte takes 11 bits with its body. The walk keeps a 4-byte
pass count for each segment and, for a segment with bytes, a 16-byte chunk,
and the packet being read a 24-byte note of it. Once the walk is done, the
packet's notes are freed and tier-1's records are built beside the walk's:
an 8-byte head for each segment and a 16-byte slice for each chunk. With the
room a list keeps as it grows, a segment of no bytes costs about 15 bytes of
heap and one of a byte about 85. The lists keep the most room when a block
holds just past a power of two of segments, 33 or 65. Neither the caps nor
`AtMost(n)` hold the records down; the input's length does.

A one-shot decode frees a tile's records before its inverse wavelet, so they
do not add to that tile's peak. They do add to the samples the earlier tiles
have put in the image, which is held until the decode returns.

Each file below is from `scripts/gen-tier1-work-bound-fixtures.py --memory
DIR`, decoded once in a release build, and the peak is "Maximum resident set
size" from `/usr/bin/time -v`. `termall_SIZE_2_P.j2k` is one tile in 4 x 4
code-blocks of `P` one-pass segments of no bytes, and `termall_SIZE_2_P_1.j2k`
the same with segments of one byte. `filled_8xR_4096_P_1.j2k` is 8 x `R`
tiles of 4096 x 4096, each an empty packet but the last, which is
`termall_4096_2_P_1`. Before is the decoder that kept about 130 bytes a
segment (#585); the runs past 20 GiB were stopped at a 20 GiB memory cap.

| File | Size | Limit | Peak | Per byte | Before |
| ---- | ---- | ----- | ---- | -------- | ------ |
| `termall_1024_2_88` | 2.3 MB | `AtMost(2^20)` | 98 MiB | 44 | 720 MiB |
| `termall_2048_2_88` | 9.3 MB | `AtMost(2^22)` | 381 MiB | 43 | 2.80 GiB |
| `termall_4096_2_88` | 37 MB | `AtMost(2^24)` | 1.50 GiB | 43 | 11.2 GiB |
| `termall_4096_2_88` | 37 MB | the defaults | 1.50 GiB | 43 | 11.2 GiB |
| `termall_2048_2_88_1` | 32 MB | the defaults | 1.25 GiB | 41 | 5.93 GiB |
| `termall_2048_2_65_1` | 24 MB | the defaults | 1.10 GiB | 49 | 5.11 GiB |
| `termall_2048_2_33_1` | 12 MB | the defaults | 604 MiB | 51 | 2.60 GiB |
| `termall_4096_2_65_1` | 96 MB | `AtMost(2^24)` | 4.41 GiB | 49 | over 20 GiB |
| `filled_8x4_4096_33_1` | 49 MB | the defaults | 4.39 GiB | 96 | 12.3 GiB |
| `filled_8x5_4096_65_1` | 96 MB | the defaults | 6.91 GiB | 77 | over 20 GiB |

The per-byte figures are bytes of peak for each byte of input, input
included. One tile of segments peaks at up to about 51 bytes a byte, and the
heap allocated at up to about 63, as some of the room the lists keep is never
written: the segment term of the `AtMost(n)` plan is about 65. The last two
rows add the 2^29 and 40 x 2^24 samples of the earlier tiles: 4.39 GiB is
under the 6.4 GiB of a file of up to 64 MiB, and 77 bytes a byte under the
102 past it. `termall_4096_2_65_1` under `AtMost(2^24)` peaks at 4.41 GiB
against the 6.9 GiB the plan gives (3.2 x 4n + 0.8 GiB + 65 bytes a byte of
input + the input).

Reproduce a row with `PEAK_FILE=DIR/termall_1024_2_88.j2k PEAK_LOG2_N=20
/usr/bin/time -v cargo test --release --test sample_limit -- --ignored
decode_the_file_in_peak_file` (100,044 KiB with the harness), and leave
`PEAK_LOG2_N` unset for the defaults. `cargo test --release --test
segment_records_alloc -- --ignored` decodes the same shapes, built in the
test, and checks their heap: a single tile under 72 bytes a byte, the
`AtMost(2^24)` file under its plan, and the filled files under 6.4 GiB and
102 bytes a byte.

**The sample path.** A 102-byte file of 23170 x 23170 samples (536,848,900,
under 2^29), one tile of five levels and an empty packet for each
resolution, has no code-block data. At the defaults it decodes in about 3.7 s
with a peak of 2.0 GiB (2,112,568 KiB). That is about 7 ns a sample, in the
inverse transform and the output, and no work bound limits it. The sample
limit does, so the time is about 7 ns x the samples it allows: about 4 s at
2^29, and 7 ns x n under `AtMost(n)`. It adds to the tier-1 time. Reproduce
it with `/usr/bin/time -v cargo test --release --test sample_limit --
--ignored the_header_only_file_spends_its_time_in_the_sample_path`.

**Zero bytes inside a code-block.** Zero bytes in a code-block's data count as
tile data, so they raise the work bound, and the decode still runs its passes
over them. `t1bomb(8192, 6, 88)` with a 120,000-byte last code-block of zeros
is 196,526 bytes, gzips to about 930 bytes with `gzip -9`, and decodes at the
defaults in 13.0 s (peak 269 MiB), about 108 µs a byte. The same file without
the zeros (76,525 bytes) is refused in 10 ms by the code-block work bound. The
file was made by `scripts/gen-tier1-work-bound-fixtures.py --memory DIR`
(`zeros_8192_6_88.j2k`, and `zeros_none_8192_6_88.j2k` without the zeros). A
length of 120,000 needs its Lblock raised: Lblock starts at 3 and the length
field is Lblock + floor(log2(88)) bits, so 8 increments (eight 1 bits and a 0)
put the field at 17 bits, enough for 120,000. Neither file is committed.
Reproduce the time with `PEAK_FILE=DIR/zeros_8192_6_88.j2k /usr/bin/time -v
cargo test --release --test sample_limit -- --ignored
decode_the_file_in_peak_file` (13.1 s, 269 MiB).

**The retry loop.** The README's loop makes at most five decodes (the first
and four retries). Each of the three bounds can be raised to 4 times its
default, so across the kinds the tier-1 work reaches about 1 + 4 + 4 + 4 + 4
= 17 times one default decode's (a first refusal can already name
`Raised(4)`). That sum is an estimate from the caps in the loop, not a
measurement. The memory peak is one decode at the largest factor,
not five, plus the tile records above.

**The time.** The file is `t1bomb(16384, 6, 27)` from
`scripts/gen-tier1-work-bound-fixtures.py`: one 16384 x 16384 tile in 64x64
code-blocks of 27 passes and one byte each. It is 228,378 bytes, and its
7.25e9 sample-passes are 97% of the code-block bound
(max(2^26, 2^15 x 228,378) = 7.48e9). At the defaults it decodes in 26 to 27 s
on one core, with a peak of 1.04 GiB. A variant of 36 passes (239,958 bytes) is
refused in 34 ms. The estimate for the slowest data is the bound times 8 ns a
sample-pass (see [The tier-1 work bound](#the-tier-1-work-bound)): 0.5 s at the
floor, and 2^15 x 8 ns, about 0.25 ms, for each byte of tile data past it. A
456 KB file taking 52.7 s at the defaults was reported in #474.

### Code-blocks and precincts per tile

The sample limit bounds the decoded buffers, but each code-block and each
precinct of a tile also costs bookkeeping, and legal 4x4 code-blocks make
their count up to the samples / 16, and small precincts one a sample. So a
tile may hold at most max(2^20, the samples the sample limit allows / 512)
code-blocks and max(2^18, those samples / 2048) precincts, counted across its
components and resolutions at full resolution, whatever the reduction or the
region. The decode counts each tile under its own header (a tile-part `COD` or
`COC` resolved over the main header's) before it builds the tile's geometry.
`read_header_with` counts each tile the decode reads under the main header,
reading nothing past the first `SOT`, and refuses a tile over a cap there when
the decode refuses it too, with the decode's error. A tile whose size shows it
within both caps is not counted. Only for a tile over a cap under the main
header does it read further. It follows the tile-parts by their `Psot`,
reading only their `SOT`s, as far as the first tile-part of the tile it
counts, and notes where it passed the first tile-part of each later tile it
reads, so the tile-parts are walked once in all and no further than the last
tile it counts (to the end where that tile has no tile-part). It reads each
such tile's first tile-part header at that offset, within its `Psot` (no tile
data, no `PPM`, nothing joined), in index order, so one tile's coding
parameters are held at a time. The decode counts each tile under its own
header in index order, so a tile-part `COD` or `COC` can take a lower tile
over a cap, which the decode then refuses first. So before such a tile is
counted, each lower tile read since the last one counted whose size does not
rule that out (at 33 resolutions a component, the most a header gives) is
counted under its own header too. Under a reduction every lower tile read is,
whatever its size, as a tile-part `COD` or `COC` can give fewer levels than
the reduction takes, which the decode checks before the caps. A lower tile
whose first tile-part has no `COD` or `COC` is coded as the main header has
it, which passed both checks, so it is skipped without reading its header or
charging the budget; finding that steps over the header's marker segments by
their lengths. The first tile refused is then the lowest, as in the decode.
With `strict` on the tiles read up to the one over a cap are looked up before
the lower tiles are counted, and where one has no tile-part the read gives the
decode's error for the tile-parts, as the decode refuses such a file before it
counts any tile. A tile-part `COD` that takes a tile over a cap with no tile
over a cap under the main header after it is left to the decode, so a file
with no tile over a cap under the main header is still read no further than
the first `SOT`. A tile-part `COD` or `COC` that brings the tile within the
caps admits it, and so does `strict` off when the tile has no tile-part, as
the decode then leaves it out. The decode parses every tile-part before it
counts a tile, whatever the selection, so it refuses a file where a tile-part
is at fault, or with `strict` on where a tile has no tile-part, with its error
for the tile-parts: the first fault its parse finds, or the missing tile. So
where the count refuses a tile, stops at a budget (below), or with `strict` on
finds a tile with no tile-part, the header read looks for that error too, with
a walk of its own (`codestream::tile_parts_fault`). It follows the parse step
for step, reading every `SOT` and every tile-part header that holds more than
`SOD`, but keeps 6 bytes a tile in place of the decode's tile records (up to
about 52 times the input plus 128 KiB, above), and, once any tile's first
tile-part has its own coding, 4 more for every tile (8 on an input of 4 GiB or
more). Where a later tile-part restates a coding value of the tile's first
tile-part, it reads that header again, at most twice a tile. The first time,
it notes where the restating header lies, 4 more bytes for every tile (8 on an
input of 4 GiB or more), and a later header of the same bytes is not checked
again. The second time, at a restating header of other bytes, the coding it
reads is kept for the tile's later restatements: about 370 bytes of heap for
each such tile, about 6 times the bytes of the smallest such tile, and more
for each `COC` or `QCC`, up to about 13 times the bytes of those tiles'
tile-parts. So the walk's work stays within a small multiple of the input: on
a 12.5 MB file of 2048 tiles whose first tile-part headers of 143 `QCC`s each
254 later tile-parts restate, the refusal takes about 135 ms in release, as
long as the decode takes to refuse it. It checks each tile's own header as it
reads the tile's first tile-part, from the header in hand, as the parse does.
It reads the main header in place and keeps no tile record, so it copies no
`PPM` data. The decode's own parse holds the `PPM` chunks in its tile records,
as the heap bound above counts. Where the read refuses no tile, a tile-part
header the decode finds at fault is left to the decode. A differential test
over every committed codestream, cut and with its `SOT`s changed, and the
`header` fuzz target keep that walk's error the same as the parse's. The count
has a budget of 2^22 steps under the main header, a step for each resolution
of each tile-component, and as many under the tiles' own headers, where
reading a header that copies the main header's coding parameters costs 11
steps a component. It leaves any tile past a budget to the decode, so only a
header of many large tiles of many components and levels gets that far, and
past it `read_header_with` can return a header for a file the decode refuses.
The walk takes no step of a budget, as it reads one `SOT` a tile-part. So the
time is one walk of the tile-parts at most plus the budgets, and the heap one
tile's header, a byte a tile for the tiles the selection reads, and 8 bytes a
tile for the offsets, except where the count refuses a tile, stops at a
budget, or with `strict` on finds a tile with no tile-part: that costs the
walk for the decode's error too: one more pass over the tile-parts, each
restated tile's first header read at most twice more, and up to 14 bytes a
tile (22 on an input of 4 GiB or more) plus the coding kept for the tiles
restated with headers that differ. Where each of 254 later tile-parts restates
a `COD` over a first tile-part header of 2^18 empty `COM`s, a refusal takes
3.4 ms on a 1 MB file of one such tile and 10 ms on 4 MB of four. Measured in
release on 65535 tiles of 1024 x 1024, each over the precinct cap under the
main header and brought within by its first tile-part's `COD`, with 255
tile-parts a tile (16.7 million tile-parts, 235 MB), reading a window of 1530
tiles: 45 ms where each tile's tile-parts come together and the window is the
last rows, so the walk runs to the end; 1.8 ms where the first tile-parts all
come first; and under a millisecond with nothing over a cap. With 16
tile-parts a tile (15.7 MB) the same reads, under `Raised(3)` (the default
refuses 1.6 G samples there, over 2^29), take 4.4 ms and 1.9 ms. With the last
tile left out and `Region::Tile` of it, the refusal takes 240 ms and 704 KiB
of heap at 255 tile-parts a tile, with `strict` on or off, where the decode's
own parse takes 1.7 s and 290 MiB (`tests/tile_parts_fault_cost.rs`). With one
tile-part a tile and the last tile refused (0.9 MB), the heap is 641 KiB.
Measured in `tests/tile_geometry_header_alloc.rs` and the tests of
`tests/tile_geometry_cap.rs`: 300 bytes of heap within the caps and 968 B for
a tile rescued; 704 KiB, one header, for 4096 components whether 4 or 256
tiles are rescued; 575 KiB for a column of 257 of 65535 tiles rescued, almost
all of it the offsets of tiles 0 to 65280; 63 ms for 1000 tiles of 4096
components each with a tile-part `COD`; and under a millisecond for 1024 tiles
whose `Psot` ends inside a `COM` that holds the next tile-part, followed by 4
MiB of `COM`. `tests/header_tile_parts_fault.rs` shows a tile refused behind a
fault in the tile-parts, with `strict` on and off. The decode can also refuse
the file before it gets to the tile refused, for what only decoding finds, and
so name another tile, kind or factor, or give another error: a fault or a work
bound in the packets or code-blocks of a lower tile (with `strict` on, data
that ends early or runs on past the last packet), or, with `strict` off, the
charge of a step for each tile-component of the tiles read that hold a sample
and have no tile-part, past the packet work bound. The header read decodes no
packet, so it does not follow the decode there; `tests/tile_geometry_cap.rs`
shows a case of the first and of the last. The main header is parsed into
memory, but its `PPM` data is checked where it is in the input, not copied:
the parse holds 16 bytes for each `PPM` segment, at most 256. On a main
header of 16.8 MB of `PPM` markers holding 4.19 million empty records,
`read_header_with` peaks at 31 KB (168 MB before) and takes 63 ms (105 ms
before), and on the same 16.8 MB as one record 31 KB (34 MB) in 29 µs (27
ms). The decode builds each tile's packet headers from the `PPM` data as it
walks the tile-parts. On a main header of 65000 one-byte `COM` segments (455
KB), `read_header` allocates 4.19 MB with a 3.1 MB peak (9.2 bytes for each
byte) and keeps nothing. The limit of 65536 marker segments caps it.

`IncrementalDecoder::header` keeps the walk and the counts of the tiles' own
headers between calls, and goes on from where the last call stopped. Calls
after each feed walk the tile-parts about once in all, and each call is
charged the budgets as a read from the start is: after each 256 KiB
fed of the 235 MB file above, 66 ms in all. Once the main header is whole,
the decoder keeps its parse, and each later call shares it instead of
parsing it, or hashing it for the keys of what is kept, again. The parse
holds about 80 bytes for each component plus the steps and precinct sizes of
its overrides (8.7 MB for 16384 components each with a `COC` of 33 precinct
sizes, a 97-step `QCC` and an `RGN`), and none of the `PPM` data. A later
call with nothing new fed, measured in a release build with a counting
allocator (`tests/main_header_alloc.rs` holds the allocations to bounds):

| Main header | Before | Now |
| ----------- | ------ | --- |
| 16.8 MB of `PPM`, 4.19 million empty records | 252 MB allocated, 168 MB peak, 109 ms | 25 bytes, 2 µs |
| 16.8 MB of `PPM` as one record | 67 MB, 34 MB peak, 30 ms | 25 bytes, 2 µs |
| 16384 components, each with `COC`, `QCC` and `RGN` (541 KB) | 11.7 MB, 6.4 MB peak, 8.5 ms | 393 KB, 0.43 ms |
| 16.7 MB of `TLM` | 33 KB, 27 ms | 25 bytes, 2 µs |

What a call on the components allocates is the header's entries for them.
Fed 64 KiB at a time with a 1 MiB tile-part, the file of 4.19 million
records takes 16 calls after the one that finds the main header whole: 4.0
GB allocated and 1.76 s before, 400 bytes and 34 µs in all now.

In a JP2 file the calls walk the boxes before the codestream until one finds
the `jp2c` box, and no call after it walks them. The walk that finds where
the codestream ends and the walk of the boxes after it go on from where the
last call left them. The header boxes after the codestream (`colr`, `jp2h` and
the others OpenJPEG checks) are read once, as the walk reaches them, and nothing
is kept of them. Each box after it that the metadata reports (`xml `, `jp2i`,
`uinf`, a `uuid` of 16 bytes or more, the first `rreq`) is kept as a 24-byte
record until the lists hold it, and each call lists those boxes in the header it
returns. Their payloads are copied once, by the first call that reads the box
whole, and each later header shares them and the lists of the boxes
(`jp2::Lists`, kept with the walk, which lets go of the records the lists hold:
an entry of 24 to 56 bytes a box, 20 to 36 on a 32-bit target, and a payload of
over 15 bytes in an allocation shared with those read in the same call, behind a
16-byte header (8 on a 32-bit target); about 3 bytes at most for each byte of
the boxes fed, and about 4.6 MiB more for the first `rreq` and about 1 MiB more
for a palette). The `ftyp`, `pclr`, `cmap` and `cdef` boxes and the `uinf` UUIDs
are read once too, by the first call that finds the `jp2c` box, and shared the
same way. A last box of length 0 runs to the
end of the bytes fed, so each call reads it, but only as far as it has not
been read: a `jp2h` there is read on from its last whole child, so each child
is read once in all, and a `colr`, `pclr`, `cmap` or `cdef` that passed is not
read again, as more bytes do not change its pass. Any other type there, and
one of those four that has not passed, is checked on its first 258 bytes at
most. Such a box of a type the metadata reports is left out of the header, as
more bytes can still change it; `finish` and `refine` report it. Fed 4 KiB at
a time, 16 MiB of a last `xml `, `uuid` or `jp2i` box of length 0 take 6 to 14
ms over 4097 calls, where they took 4.4 to 5.0 s when each call copied the
box. One read of each file takes 1.5 to 10 ms, so that is one to a few reads,
and most of it is the calls' own cost of about 2 µs each
(`header_after_each_feed_of_a_reported_box_of_length_0_costs_about_one_read`
in `tests/incremental_header_cost.rs`). A million 8-byte `xml ` boxes take 37
to 75 ms over 2049 calls, under one read of the file, where they took about 7
s when each call built the lists of every box so far, and a million 9-byte
boxes about the same
(`header_after_each_feed_of_a_million_xml_boxes_costs_about_one_read`; all at
1-minute loads of 3 to 9). So the cost of a call is the boxes before the
codestream, and the child of such a `jp2h` that the input ends inside, plus
the tile-parts, boxes and children fed since, up to the budgets.
Fed 4 KiB at a time, a JP2 file of a million empty tile-parts and then a 4 MB
`colr` of length 0 takes about 120 ms in all. One of a million 8-byte `free`
or `uuid` boxes after its `EOC` takes 6 to 8 ms, and one of a million 15-byte
`colr` boxes about 17 ms. One with a `jp2h` of length 0 there, of an `ihdr`
and a million 8-byte `free` children, takes about 50 ms, about what one read
of the whole file takes, and with 15-byte `colr` children about 60 ms; one
with a `pclr` of length 0 of 1024 entries of 255 columns, then 8 MiB more,
takes about 5 ms. None of these keeps anything between calls past the walks.
One of a million 8-byte `xml ` boxes there takes 37 to 75 ms, as above, and
keeps 25.8 MB between calls, 3.1 bytes for each byte of those boxes, in the
lists the headers share. A main header of megabytes of `PPM` data is parsed
once, and so is one refused once it is whole: a later call gives the error
kept. On the 4.19 million records with the last `Nppm` one byte past the
data, a later call allocates 55 bytes in about 3 µs (64 KB and 63 ms when
each call parsed it again), and 16 calls fed 64 KiB at a time 880 bytes and
26 µs in all (1.0 s). Before that, while the bytes fed end inside the main
header or before a JP2 file's `jp2c`, each call goes on from the last whole
marker segment or box, so the calls read them about once in all (a 256 KiB
`PPM` main header fed 256 bytes at a time: 506 times over before, once now).
One case is read from the start on each call: a box of length 0 before the
codestream, which runs to the end of the bytes fed. Where a `jp2c` box ends
inside its own main header, the walk of the segment and tile-part lengths
after it, which finds where the codestream ends, also goes on from where the
last call left it, so a large `Psot` that puts that end gigabytes away costs
each call only the bytes fed since (a 33 KB codestream cut inside its main
header, then a `Psot` of 16 MiB, fed 256 bytes at a time: about 79 KB walked a
call before, a few bytes now). Where the bytes after the box are not marker
segments, the codestream is the box's payload whatever follows, and the calls
give the error kept from the first read that finds that, holding under 4 KB.
To go on from where it stopped, the decoder keeps what the main header's
segments read so far set, held while the main header stays cut short, whether
or not `header` is called again. Each override of a component's coding keeps
its parsed form: up to about 20 bytes for each byte of `COC`, `QCC` and `RGN`
segments, plus under 1 KB and 4 bytes for each component, held with no
override at all (66 KB at 16384 components). The figure includes the spare
room in the tables that hold the overrides, which grow by doubling. A one-step
`QCC` on each of 129 components is near the most: 19.6 bytes for each byte in
all, and 18.5 over that fixed part. Its component index is one byte, as in any
file of at most 256 components, and at 129 entries the tables leave nearly
half their room spare: 903 bytes of segments keep 17.7 KB. With two-byte
indexes, the ratio in all is 17.0 at 257 components and 16.8 at 4097. At 16384
components, a power of two, 128 KiB of one-step `QCC` segments keep 1.54 MB,
about 12 bytes for each byte. A component holds at most one `COC`, one `QCC`
and one `RGN`: a `COC` of precincts, a 97-step `QCC` and an `RGN` for each of
16384 components, 4.2 MB of segments, keep 12.2 MB. `PPM` segments keep 24 to
48 bytes each, because their table grows by doubling (24.0 at 1024 segments,
48.0 at 1025); the rest (`POC`, of 32 volumes at most, `CRG`, the `TLM` count)
is small. The total is about 13 MB at most: those three segments on each of
16381 components, a `CRG`, a `POC` of 32 volumes and 16385 `PPM` segments keep
13.07 MB (`tests/incremental_header_cache_alloc.rs`). That is within a few
hundred bytes of the most under the 65536 segments a main header may have: the
`PPM` segment past 16384 doubles their table (393 KB) and costs 3 components
(about 2 KB). The header of a tile-part not yet fed in full, or of a last
tile-part whose `Psot` is 0, is read again on each call. What it keeps for the
tiles over a cap, about 140 bytes for each tile counted under its own header
and up to 9 bytes for each other tile: a byte for each tile of the grid, and 8
for each tile up to the last one the selection reads, where the walk notes
where its first tile-part starts (about 576 KiB at 65535 tiles), is held until
the options change, which drops it. Once the main header is whole, it keeps
the parse of it: 16 bytes for each `PPM` segment and none of the `PPM` data
(4576 bytes after a call on a 16.8 MB main header of `PPM` data), and 8.7 MB
at most, for 16384 components each with a `COC`, a `QCC` and an `RGN`.
The counts of the tiles' own headers are keyed on the `MainKey` taken from
that parse. A file whose tiles' sizes show them within the caps keeps only that
parse
(`tests/incremental_header_cache_alloc.rs`); any other keeps a few hundred
bytes more, plus the per-tile counts. The walk for the decode's error for the
tile-parts is kept too, with its heap above, where it stood after the last
tile-part it read whose `Psot` is not 0 and whose end is followed by an `SOT`:
every step before there read only bytes a longer input holds the same. Each
call that refuses a tile, stops at a budget or meets a tile whose own header is
at fault goes on from there, reading the tile-parts fed since and the one it
was kept before.
It checks each tile's own header as it reads the tile's first tile-part, and
the tile's `POC` volumes as each later one adds to them, so a walk that stops
on a fault is kept at the start of that tile-part and reads it again on the
next call. The walk depends on no option but `strict`, which the header read
always has off, so it is kept over a change of options. With tile 0 refused
and `Region::Tile(0)`, calls after each 1 MiB fed of the 235 MB file took 21.5
s in all with a walk from the start on each, and take 170 ms. With tile 1's
own header at fault as well they took 18 s and take 1.8 ms: the walk stops at
that header and is kept there, so a call reads only the tile-part at fault.
The fault is held, as more bytes raise the cap, and the count under the
largest cap that decides so passes with no tile over a cap under the main
header, so it runs once, not at each call. On a file of 65535 tiles of 4096
components and 255 tile-parts each (233 MB), whose count runs out of its
budget and whose header reads, they took 6.9 s and take 410 ms, most of it the
budget each call spends. These are in `tests/incremental_header_cost.rs`,
which bounds each by 8 times one read of the whole file. With `strict` off, as
`IncrementalDecoder::header` reads, the `TNsot` look-ahead is not taken: it
would read past the tile-parts walked, and it changes no step and no error of
that walk, as "tile N declares A tile-parts in one `SOT` and B in another"
gives the counts the two `SOT`s state. In an `IncrementalDecoder` a refusal
under the default or a `Raised` limit is a wait (`Waiting::SampleLimit`), as
the caps grow with the bytes fed.

A refusal names the `SampleLimit::Raised` factor of `sample_limit` that admits
both the tile's precincts and its code-blocks, or twice the factor it ran
under when that is more, as the work bounds do, since the tiles after it are
not counted. Past `u32::MAX` times the default it names `Unlimited`. Under
`AtMost(n)` the caps scale from `n`, and a refusal names no retry.

Measured on the heap over the output, empty code-blocks take 88 bytes each,
whatever the shape: 2^21 4x4 code-blocks with no levels under
`AtMost(2^30)` (`tests/tile_geometry_alloc.rs`), and the same for 4
components and 2 levels or 3 components and 5 levels. A precinct, its
code-blocks included, takes about 250 to 720 bytes: 252 for 2^21 1x1
precincts of one code-block each under `AtMost(2^32)`, 720 for one
component of 8 levels in 4x4 precincts. With every block coded, a
4096x4096 tile of 2^20 4x4 code-blocks (`t1bomb(4096, 2, 1)`) peaks at
about 305 MiB of heap, 241 MiB of it over the 64 MiB of output, about 241
bytes a code-block. The struct sizes (`BlockState` 24, `CodeBlock` 88, two
tag-tree nodes of 8 each at 4/3 per leaf) give about 133 bytes a block,
and a coded block adds its boxed `SegmentStates` of 80 bytes and its
lists. So at the caps a tile's code-blocks hold up to about 0.47 bytes per
sample the limit allows (241 bytes over 512 samples a block) and its
precincts up to about 0.35 (720 bytes over 2048 samples a precinct), so a
tile at both caps up to about 0.82 bytes per sample: about a fifth of the 4
bytes per sample of output the same limit allows. Past the 2^29 floor that
share holds at every size, as both caps and the output grow with the
limit; below it, the floors are what a tile may hold.

At the floor, a one-tile image at least 72 samples wide and under 2^29
samples fits in 32x32 blocks (23170x23170 needs 527,259; 64x64 blocks need
132726 at the limit; 64 x 2^23 needs 770,048). A thinner image is refused
(66 x 8,134,407 needs 1,128,027; 32 x 2^24 needs 1.54 M; 1 x 2^29 needs
16.7 M), as is one tile in 16x16 blocks or smaller near the limit, unless the
limit is raised. A tiled image is held to the caps one tile at a time.

Before the caps grew with the limit, a 40000x40000 one-tile image of one
component in 32x32 code-blocks with 5 levels (2,083,325 code-blocks), padded
to 210 MB so that the default sample limit admits its 1.6 x 10^9 samples, was
refused at every option with `retry_with()` of `None`, while `read_header`
returned `Ok`. It now decodes at the defaults (its cap is 3,281,250
code-blocks). Measured on a release build, with empty code-blocks
(`forty_thousand_square_in_32x32_blocks_decodes_at_the_defaults` in
`tests/tile_geometry_cap.rs`, ignored), against `opj_decompress` 2.5.0, both
bit-exact against each other:

| Decoder | Reduction | Time | Peak RSS |
| ------- | --------- | ---- | -------- |
| rust-j2k | 3 | 0.43 s | 419 MiB |
| `opj_decompress -r 3` | 3 | 0.53 s | 699 MiB |
| rust-j2k | 0 | 17.5 s | 7.65 GiB |
| `opj_decompress` | 0 | 19.2 s | 6.55 GiB |

The times include reading the 210 MB file and, for `opj_decompress`, writing
its output.

## The tier-2 work bound

The decode bounds the steps of its packet-header walk (#235, 2026-11-11). This
section says what a step is, why the bound is needed, and what it refuses.

### Stepping over code-blocks

A packet header names every code-block of its precinct, in raster order,
and reads tag-tree bits for each one not yet included. Once a node of the
inclusion tree is known to lie past the current layer, every code-block
under it is excluded from that packet without reading a bit. The decode
steps over them in one go: the rest of the node's span on the current row,
or all of its rows when it spans the precinct's width. It keeps the spans it
has found for the rows below. This yields the same inclusion and tag-tree
state as reading each code-block in turn
(`stepping_over_unread_spans_reads_as_every_leaf_does` checks this over
3000 random precincts and layer sequences). The work of a header is then
proportional to the bits it reads plus the code-blocks it includes, plus
one step for each span it steps over.

That matters for real files: OpenJPEG's encoder sets every packet's
"present" bit, so each layer's header names all of its code-blocks even
when almost none are included. `opj_compress -b 4,4` with 64 or 100 layers
on a nearly flat 2048x2048 image (`tests/fixtures/work_bound/opj_*`) used to
visit 262144 code-blocks per layer; it now decodes in 0.15 s.

### The bound

The walk needs a bound because a one-byte header can still step over each
row of its precinct, and a positional order can sweep positions that hold
no packet. Walking every tile's packets may take at most max(2^24, 32 × the
tiles' data bytes) steps. A step is a packet read, a span stepped over, or a
sweep position, once for each (component, resolution) checked there. Only
the pairs that hold a precinct are checked, and RPCL sweeps no resolution
where none does. Code-block entries that read a bit are not counted, since
the header's bytes already pay for them. A tile-component that holds no
sample costs 32 steps for each of its resolutions
([Tile-components with no sample](#tile-components-with-no-sample)). Past
the bound the decode is `Limit`. It is one bound for the whole decode, not
one per tile. `DecodeOptions::packet_work_limit`
raises it (`WorkLimit::Raised(n)`, n times the floor and the rate) or lifts
it (`WorkLimit::Unlimited`), for the walk `read_header_with` makes too
([The `read_header` walk](#the-read_header-walk)).

Measured on release builds (`scripts/gen-work-bound-fixtures.py`):

| Shape | Size | Before #235 | After #235 | OpenJPEG 2.5.0 |
| ----- | ---- | ----------- | ---------- | -------------- |
| LRCP, 2^17 4x4 code-blocks, 1000 one-byte packets | 1.1 KB | 4.6 s | decodes, 14 ms | 6.8 s |
| LRCP, 2^14 code-blocks, 65535 layers | 66 KB | 28.7 s | decodes, 8 ms | 0.3 s |
| LRCP, 2^19 code-blocks, 65535 layers | 66 KB | | decodes, 0.09 s | 26.5 s |
| As above, first packet resolves the root (`t2skip`), 2^19 blocks | 66 KB | | `Limit`, 0.5 s | 37.7 s |
| `t2skip`, 512 x 256 code-blocks, 40000 layers | 40 KB | | `Limit`, 0.4 s | 6.1 s |
| PCRL sweep, 1024 components, step 2 on a 2048x2048 tile | 9.3 KB | 28.9 s | `Limit`, 0.3 s | 37.4 s |
| CPRL, one 2^24-row column, 31 POC volumes | 819 B | 6.5 s | `Limit`, 0.1 s | 20.6 s |

The bound scales with size, so a large file of the same shape still takes as
long as its bytes allow: `t2skip` in 153 tiles, 10 MB, is refused after 3.1 s,
about what 10 MB of real data takes to decode. A step costs 1 to 55 ns: a
positional walk's points over 16384 components and 200 tiles, each with a
packet to read, take 24 to 28 ns a step over 32 POC volumes and 33 to 55 ns
with none. The conformance codestreams over 100 KB decode at 0.19 (`p1_05`) to
0.73 (`p1_04`) µs a byte, the best of five release-build decodes of each. The
bound comes to about 0.02 to 1.8 µs a byte, so at most a refusal takes about
2.5 times the slowest conformance decode per byte. Over all 23 the
range is wider, 0.06 to 0.75 µs a byte. The cheapest refusals are in the layer
orders over resolutions with no precinct, at about 2 ns a step: `layer_edge`
(655 KB, 33 steps a byte) is refused in 0.015 to 0.04 s, 0.02 to 0.06 µs a
byte, and OpenJPEG decodes it in 0.08 s.

### Encoder output against the bound

Encoder output stays far below the bound. Every conformance file spends under
0.5% of it (`p1_05` the largest share, at 0.247 steps per byte; `p0_13` spends
0.76 per byte but is 2.5 KB, under the floor). `opj_compress` output takes 0.04
to 88 steps per byte; the high end is files of a few hundred bytes with 4x4
code-blocks and 64 or 100 layers, which stay under the floor (the committed ones
use under 0.1% of it). The largest share is 12.8%: a sparse 2048x2048 image in
4x4 code-blocks with 64 layers, 469 KB at 4.6 steps per byte.
`every_committed_file_walks_far_below_the_work_bound` (in
`src/tier2/work_bound_tests.rs`) prints the table for the committed files and
asserts each is under 1/32 of it.

### Tile geometry

At full resolution, setting up a tile's geometry is not counted, but for a
tile-component that holds no sample
([Tile-components with no sample](#tile-components-with-no-sample)). A tile of
one sample at an odd origin has 32 resolutions per component that hold no
precinct, and each component of each tile costs about a byte. Since #271
those resolutions get no band or code-block geometry, and the walk checks no
component there. Since #272 they list no subbands at all: Tier-1 and the
inverse DWT pass them through from the tile-component's rectangle, with no
buffer. Measured on release builds, decode only (`deep` in
`scripts/gen-work-bound-fixtures.py`, a row of one-sample tiles at y = 1, 32
levels, one layer, every packet 0x00; OpenJPEG's time includes writing its
output):

| Shape | Size | Before #271 | After #271 | After #272 | OpenJPEG 2.5.0 |
| ----- | ---- | ----------- | ---------- | ---------- | -------------- |
| 1 tile, 16384 components | 66 KB | 0.5 s, 383 MB | 0.19 s | 0.11 s | 0.45 s, 192 MB |
| 64 tiles, 1024 components | 70 KB | 1.7 s | 0.51 s | 0.30 s | 0.29 s |
| 64 tiles, 16384 components | 1.1 MB | `Limit`, 21 s | 11.3 s, 226 MB | 6.9 s | 5.6 s, 1.3 GB |

The "After #271" and "After #272" columns were measured together; the
"Before #271" column is from an earlier session on other load.

The last is about 6 µs a byte, 1.2 times OpenJPEG, and the slowest shape
known per byte. The same change lets the layer orders decode 8 such
components in one tile, and the positional orders a 16-component column
of 2^17 rows, which were `Limit` and which OpenJPEG decodes
(`tests/work_bound.rs`).

### Tile-components with no sample

A tile narrower or shorter than a component's sub-sampling holds no sample
of it (ISO B.3, Eq. B-12). Such a tile-component has no precinct and no
packet, and decodes as the standard defines it (#595). OpenJPEG 2.5.0
agrees where it decodes such a file, and fails some
([openjpeg-departures.md](openjpeg-departures.md#a-tile-with-no-sample-of-a-component)).
Its setup and decode still cost about 0.3 µs, plus 0.1 µs for each
resolution, and no byte pays for them. So each resolution of a tile-component
with no sample costs 32 steps, as the end of a tile's data does with `strict`
off: the default bound's 2^24 steps hold about a quarter of a second of it. A
tile-component that holds a sample has a packet, which pays for it, so a file
without an empty one spends no more than it did.

A tile that holds no sample of any component needs no tile-part (#817). The
check for such a tile groups the components by their sub-sampling factors,
built in one step a component, and costs at most 256 row and 255 column tests
a tile, with no allocation, however many components there are.

Measured on release builds. Each shape is one-sample tiles from the origin,
component 0 full size and the others sub-sampled 255 both ways, so each of
them holds one sample, in one tile, and every other tile holds none. The
first three are `one_tile_holds_the_rest` in `tests/empty_tile_component.rs`,
with the sample in tile 0; the last is `tilecomp_255_16384` from
`scripts/gen-tile-header-fixtures.py --big`, with the sample in the last
tile. "Not charged" is the decode with the fix for #595 but without the
charge.

| Shape | Size | Not charged | Charged | OpenJPEG 2.5.0 |
| ----- | ---- | ----------- | ------- | -------------- |
| 64x64 tiles, 4096 components | 78 KB | 10.2 s | `Limit`, 0.2 s | 11.2 s, 17.8 GB |
| 64x64 tiles, 16384 components | 127 KB | 30.3 s | `Limit`, 0.24 s | |
| 32x32 tiles, 4096 components, 32 levels | 163 KB | 15.7 s | `Limit`, 0.24 s | |
| 255x255 tiles, 16384 components | 1.0 MB | over 120 s | `Limit`, 0.3 to 0.5 s | 25 s, 55 GB |

The OpenJPEG figure for the last shape is from #256.
`the_setup_of_an_empty_tile_component_spends_the_work_bound` checks the
charge against the default bound, with and without wavelet levels.

### Geometry at a reduction

At a resolution reduction the geometry is counted too: one step for each
code-block of a resolution the reduction drops (#281). Every tile builds its
geometry at full resolution whatever the reduction, and the per-tile caps on
precincts and code-blocks do not bound a file of many tiles. Once the sample
limit was counted at the reduction, a small file could build a great deal of
geometry it never decodes: 2800x2800 tiles in 4x4 code-blocks, six levels, one
empty byte per packet, decoded at reduction 6, took 10.3 s for 256 tiles
(5.5 KB), 147 s for 4096 tiles (87 KB) and about 40 minutes for 65025 tiles
(1.4 MB). Each is now refused in about 1.1 to 1.7 s.

Nothing else of the geometry needs a charge. Each precinct is already paid
for: the walk reads each precinct's packet in each layer, a step each,
whatever the reduction. Each code-block of the kept resolutions holds at
least one sample, so there are no more of them than the reduced image's
samples (under a window or a tile, the reduced samples of the tiles read),
which the sample limit holds. With 4x4 code-blocks and the default precincts
that is samples / 16, 2^25 at the 2^29 floor, about 1 to 2.3 seconds to
build at 30 to 70 ns each (arithmetic from the per-block cost, not measured
at that count). Past 64 MiB of input the limit is 8 samples per byte, so
there is at most one code-block per two bytes of input, or 15 to 35 ns of
build time per byte. Small precincts can force code-blocks down to 1x1,
and then it is the per-tile caps on code-blocks and precincts that bound
each tile. A decode at full resolution drops no resolution, so it spends
exactly what it did before; a file built to spend
exactly the bound (`the_layer_orders_charge_each_component_they_check` in
`tests/work_bound.rs`) still decodes.

A code-block costs about 30 to 70 ns to build, a few steps' worth, but one
step each keeps real files far inside the bound. At reductions 1 to 3 the
committed files spend at most 1.6% of it (a sparse 2048x2048 image in 4x4
code-blocks at reduction 3); the Sentinel-2 10 m band about 0.15%; a
2^28-sample single tile in 64x64 code-blocks about 0.4%; and of the
Sentinel-2, GDAL and OpenJPEG test files measured, none more than 1.9%
(`s2_MSK_QUALIT_B02.jp2` at reduction 3).

### Packets a POC sequence reaches twice

A POC marker's volumes may reach the same packet more than once; the
first reads it and the rest skip it (OpenJPEG's `include` array). The
decode keeps one bit per packet the volumes reach, and skips, by that
bitmap, a packet already read in about 4 ns, without a step: there are at
most 31 skips per packet read, and charging them would refuse the 1 MB
file in the first row of the table below. The bitmap is used when it has no
more bits than the steps left, since a walk that reads every packet takes a
step for each; that keeps it under 2 MB below the floor and 4 bytes per byte
of data above it. `read_header` holds the same bitmap, sized from the decode's
bound for the same tile data, so it holds a bitmap wherever the decode does. A
walk in layer orders that reaches more packets than its steps left cannot
finish and is `Limit` before it starts.

With more packets than the bitmap holds, a walk with a positional order can
pass over precincts, so the decode instead keeps a count per precinct of
the layers emitted. Each volume emits a precinct's layers from 0 up, so a
packet was emitted before exactly when its layer is below that count. The
counts take 4 bytes per precinct of the tile, whatever the packet count:
at most 1 MB under the 2^18 precincts a tile may hold at the floor of the
sample limit, and 2 bytes for each 1024 samples the limit allows past it.
The bitmap stays capped at the default bound's size and the counts do not
grow as the walk goes, so raising the bound raises the time a file may take,
not its memory. That holds with `strict` off too, where the walk counts every
packet past the end of the data, a step each, without reading it: those
packets take no memory of their own.

Each skip by the counts is charged 12 steps. The counts replaced a set of
the packets read (#438), where a skip was a lookup that missed the cache,
80 to 180 ns, so 12 steps priced a step at 15 ns, toward the cheap end of
what a step takes. The charge is kept, so the same files are refused, and
it errs higher still. The set held an entry for each packet past the end
too, so with `strict` off its memory grew with the bound. Measured on
release builds, each with the same result before and after:

| File | Options | With the set | With the counts |
| ---- | ------- | ------------ | --------------- |
| A 200-byte fuzz input | `strict` off, `Raised(8)` | `Limit`, 26.7 s, 3.6 GB | `Limit`, 2.8 s, 33 MB |
| `pocspent_2tiles_60000_559.j2k` | `strict` off, `Raised(3)` | `Limit`, 6.4 s, 887 MB | `Limit`, 0.74 s, 2.9 MB |
| The same | strict, `Raised(3)` | `Codestream`, 0.00 s, 2.9 MB | `Codestream`, 0.01 s, 2.8 MB |
| 2^14 precincts in RPCL, 10^7 packets in the data | `strict` off | `Limit`, 78 s, 7.1 GB | `Limit`, 5.4 s, 16 MB |
| The same | strict | `Codestream`, 3.4 s, 237 MB | `Codestream`, 0.55 s, 16 MB |
| `setskip(65535, 31)` | strict | `Limit`, 20.8 s, 240 MB | `Limit`, 0.72 s, 19 MB |

With `strict` off a decode now holds what a strict one does
(`packets_past_the_end_take_no_memory_under_a_raised_bound` in
`tests/strict_off_poc_alloc.rs`). The timings ran beside other work, so
the "With the set" column is slower than the table below for the same
shapes; that table's memory for the shapes past the bitmap is from before
the counts.

`read_header`'s walk keeps no counts: past its bitmap, only where the decode
would keep them, it gives up. For a `Psot = 0` codestream in a JP2 file the
codestream then runs to the end of the file, like the other tiles too costly to
walk (`a_psot_zero_tile_too_costly_to_walk_reads_to_the_end` in
`tests/psot_zero.rs`): boxes after `jp2c` are not reported, and the decode
refuses their bytes as left after the last packet. `setskip(1024, 31)` (the
shape in the last row of the table below, with 1024 layers and 31 identical
volumes), 1.0e7 packets reached, ends at its box and decodes, as on OpenJPEG;
`setskip(2048, 2)`, 2.0e7, runs to the end
(`a_psot_zero_poc_sequence_ends_at_its_box_within_the_decodes_bitmap` in
`tests/work_bound.rs`). Measured on release builds (`pocdup` in
`scripts/gen-work-bound-fixtures.py`; times and peak memory; `read_header` is on
the `Psot = 0` JP2 form):

| Shape | Size | `decode` before #261 | `decode` after #261 | `read_header` before #261 | `read_header` after #261 | OpenJPEG 2.5.0 |
| ----- | ---- | -------------------- | ------------------- | ------------------------- | ------------------------ | -------------- |
| 16 precincts, 65535 layers, 31 identical volumes | 1 MB | 5.7 s, 105 MB | 0.15 s, 3.5 MB | 5.3 s, 105 MB | 0.15 s, 3.5 MB | 0.10 s, 9 MB |
| 160 components, 65535 layers, 2 volumes | 10.5 MB | 4.5 s, 824 MB | 0.32 s, 14 MB | 4.2 s, 824 MB | 0.33 s, 14 MB | 0.57 s, 37 MB |
| 160 precincts, 65535 layers, 32 volumes | 10.5 MB | 65 s, 824 MB | 1.5 s, 14 MB | 71 s, 824 MB | 1.5 s, 14 MB | refused, 32 POCs |
| 2^14 precincts, 65535 layers, 2 volumes, 10^7 packets in the data | 10 MB | `Codestream`, 1.7 s, 828 MB | `Limit`, 0.003 s, 16 MB | 1.8 s, 828 MB | 0.003 s, 16 MB | 53 s, 2.1 GB |
| The same in RPCL | 10 MB | `Codestream`, 1.9 s, 828 MB | `Codestream`, 1.2 s, 238 MB (before #438) | 2.0 s, 828 MB | not walked, 0.004 s, 16 MB | 153 s, 2.1 GB |
| `setskip(65535, 31)`: RPCL, 6.5e8 packets reached, 1.4e7 read | 14 MB | decodes, 46.7 s, 240 MB | `Limit`, 5.5 s, 240 MB (before #438) | 44 s | not walked, 0.003 s, 19 MB | |

### Valid files the bound refuses

The bound does refuse some valid files. Take one tile, no wavelet levels,
4x4 code-blocks in one precinct, LRCP, and many layers that each include
one new code-block at a scattered place (one pass, one byte), with the
blocks included earlier reading a "no new passes" bit. The new blocks keep
the inclusion tree from settling high up, so each layer steps over many
spans narrower than the precinct, one step per row each: about W·√n steps
a layer for a precinct W blocks wide after n layers. The steps per byte
grow with the layer count, so no constant per byte admits the whole class.
At 2048x2048 or more it passes the bound from about 600 to 800 layers:

| Image | Layers | Size | Refused after | OpenJPEG |
| ----- | ------ | ---- | ------------- | -------- |
| 2048x2048 | 800 | 527 KB | 1.1 s | 6.9 s |
| 2896x2896 | 600 | 343 KB | 1.2 s | 10.5 s |
| 2896x2896 | 800 | 585 KB | 1.5 s | 15.4 s |

OpenJPEG decodes all three. No encoder in the corpus writes this shape; the
files were built by hand for #235.

The charge on skips past a POC sequence's bitmap refuses another class. Take
one 38608x1 tile in RPCL, no wavelet levels, 1x1 precincts, one
component at `XRsiz` 254 and 64 at 255. The first sets the sweep's step to
254, which meets only the first of each other component's 152 precincts,
so the volumes reach 9880 packets a layer but read 216. That is more than
the bitmap may hold, so the packets read are held as counts, and every volume
after the first skips each of them at 12 steps. With 2048 layers (442 KB)
one volume decodes and 31 are `Limit` after 0.05 s; OpenJPEG decodes both
in 0.14 s or less. `setskip` in `scripts/gen-work-bound-fixtures.py`
writes the shape, and `skips_from_the_poc_counts_are_bounded` in
`tests/work_bound.rs` builds it. It was found in #261.

### The `read_header` walk

The bound covers the walk `read_header` makes for a `Psot = 0` tile-part
([`Psot = 0` at the end of
`jp2c`](openjpeg-departures.md#psot--0-at-the-end-of-jp2c)). That walk counts
the same steps under its own bound, max(2^22, 8 × the tile's data bytes), no
larger at any size, so for a single-tile codestream a tile that walk finishes
is one the decode's walk finishes too. A JP2 decode makes that walk first, and
then walks the tile again under a fresh bound, so it can spend about 1.25 times
the decode's bound (`jp2_t2_sweep_cprl_tall` in
`tests/fixtures/psot0/README.md`). The decode's bound does not replace that
walk's geometry bound of 2^14 code-blocks: `read_header` allocates for its
walk, and a geometry bound at the decode's 2^20 code-blocks or more would let
`read_header` hold about 150 MB for a 66 KB file.

The walk to the box end also changes what a decode returns, not only how long
it takes. When it gives up at the default bound, the tile-part runs to the end
of the file, and the boxes after `jp2c` count as bytes left after the last
packet. A raised `packet_work_limit` lets the walk finish and end at the box.
So raising the limit can change the outcome of a decode without any
`Error::Limit` having asked for it. At the default,
`tests/fixtures/psot0/jp2_t2_sweep_cprl_poc.jp2` and
`tests/fixtures/work_bound/jp2_t2skip_512_20000.jp2` give
``codestream: tile 0 has 6 bytes left after the last packet; with `strict` off
this is not refused``, and with `strict` off, a report with a
`LeftoverBytes` entry. Under `WorkLimit::Raised(2)` both decode completely, with
an empty report. OpenJPEG reads every such tile-part to the end of the file and
ignores the bytes left after the last packet, whatever
its walk costs ([`Psot = 0` at the end of
`jp2c`](openjpeg-departures.md#psot--0-at-the-end-of-jp2c)), and decodes the
first file. It fails on the second for another reason ("segment too long" in a
code-block).

## The tier-1 work bound

Each coding pass of a code-block scans all of the block's samples, however few
bytes the pass carries, and a packet header can ask for a block's 88 passes
(3 × 30 − 2, for 30 bit-planes) in about 4 bytes. The decode counts the work of
each tile as the passes the block decoder runs times each block's samples,
before it decodes the tile's code-blocks. Each block counts the passes its
packets give it, at most `3 × top − 2` for its `top` coded bit-planes, and the
blocks a resolution reduction drops are not counted. The decode may spend
max(2^26, 2^15 × the tiles' data bytes) such sample-passes, one bound for every
tile; past it the decode is `Limit` (#250, 2026-11-12).
`DecodeOptions::code_block_work_limit` raises or lifts it.

A sample-pass costs about 3.3 ns where the pass finds little to code, but
7 to 8 ns on the data slowest to decode (every byte 0x4e), so the floor is
about 0.5 s and the rate about 0.25 ms a byte. A crafted 1024x1024 file of 64
passes per block that spends the floor decodes in 0.49 s, and a 4096x4096 file
of 27 passes per block that fits just under the bound (14 KB) in 3.9 s,
where `opj_decompress` takes 0.83 s. Measured on
release builds (`scripts/gen-tier1-work-bound-fixtures.py`; `t1bomb` is one
tile, no wavelet levels, every 64x64 code-block included with 88 passes
and one byte):

| Shape | Size | Sample-passes | Before #278 | After #278 | OpenJPEG 2.5.0 |
| ----- | ---- | ------------- | ----------- | ---------- | -------------- |
| `t1bomb`, 8192x8192 | 76 KB | 5.9e9 | decodes, 19.3 s | `Limit`, 6 ms | decodes, 9.0 s |
| `t1bomb`, 1024x1024 (committed) | 1.3 KB | 9.2e7 | decodes, 0.29 s | `Limit`, under 1 ms | decodes, 0.14 s |

With the bound lifted, the 8192x8192 file decodes in the same 19 s
(`the_issue_bomb_decodes_with_the_limit_lifted` in `tests/work_limit.rs`,
ignored by default).

The bound is about 2.35 times the most encoder output spends. Over the
committed files, the conformance corpus and the real-world files, most spend
under 120 sample-passes per byte;
`tests/fixtures/budget/flat_1024_lossless.j2k` spends 7100 in 202 bytes, under
the floor. Encoder output that spends the most per byte has many code-blocks
that each run many passes for a few bytes. `opj_compress` 2.5.0 writes the most
with no wavelet level (`-n 1`) on a flat image, where every block does: a flat
16-bit 8192x8192 image (221 KB) spends 13933 per byte, 42.5% of the bound, and
RLCP, `-M 8` or 2048x2048 tiles change little; flat 8-bit spends 7230, 22%.
With one level (`-n 2`), a flat 16-bit image with 256 specks spends 12396, 38%.
At the defaults, a flat 16-bit image with 4 to 64 sparse specks spends about
5600, 17% (8192x8192 with 64 specks is 20 KB). Smooth fields, noise and
photographs (lossless and 9/7 at ratios from 20 to 10000, 16x16 to 64x64
code-blocks) spend far less. The committed `opj_flat2048_16bit_n1`
(2048x2048, 16-bit, `-n 1`, 14 KB) spends 13933 per byte, 42.5%, and
`opj_specks2048_16bit` (2048x2048, 16-bit, 128 specks, 28 KB) 3600, 11%.
`every_committed_file_decodes_far_below_the_tier1_work_bound` (in
`src/tier1/work_bound_tests.rs`) prints the table for the committed files and
asserts each is under half the bound, which the worst encoder output passes
with room.

A crafted file can ask for about 100000 sample-passes a byte (88 passes over
4096 samples for about 4 bytes of packet header and data); the bound allows
32768, about a third of that, and refuses the file before doing the work. So
the gap between what encoders write and what a file can ask for is only about 7
times. A file at the bound still takes about 0.25 ms a byte, against the 0.2 to
0.7 µs a byte real data takes; a valid file a little past what was measured,
such as a flat image coded with no wavelet level at a little more than twice
the passes per byte, would be refused, and `code_block_work_limit` is the way
to decode it. The rate stays 2^15 rather than 2^14, which would refuse the
`-n 1` files, and it is scaled by the tile bytes, packet headers included, as
the tier-2 bound is (#278, 2026-11-12).

### HT code-blocks

The bound counts HT code-blocks too: `tier1::work` asks the block's coder for
its passes (`ht::passes_run`), so an HT block costs the passes its decode
runs over its samples. That is at most the three of one HT set (cleanup,
SigProp and MagRef), however many passes its packets name, and one pass when
its refinement segment is empty or has no bit-plane left to refine. The unit
test `the_work_counts_the_passes_an_ht_block_runs` pins each case. In a
MIXED tile-component each block costs what its own coder runs, so a Part 1
block there costs its Part 1 passes
(`the_work_counts_each_blocks_own_coder_in_a_mixed_tile_component`).

Because an HT block runs at most 3 passes, the bound cannot refuse an HT file at
the default. A block's work is at most 3 × 4096 = 12288 sample-passes. A block
of no bytes in its first contribution holds only placeholder passes and does no
work, so a counted pass needs a cleanup segment of at least 2 bytes. With the
block's packet header (7 bits for one pass, 11 for two, 14 for three) that is
about 1400 sample-passes a byte for one pass, 1900 for two and 2600 for three.
So the most an HT file asks for a byte is about 2600, against the bound's 32768,
12.6 times more. Only the sample limit bounds an HT decode, and the work under
it is at most 3 sample-passes per sample: an image of 2^29 samples asks for
1.6e9 sample-passes. The worst case is a one-column image, which makes 1x1024
blocks, at the slowest rates below (10 to 13.7 ns): 16 to 22 s (extrapolated,
not measured). Past 64 MiB of input the sample limit grows by 8 samples per
byte, which is at most 24 sample-passes per byte, or 0.25 to 0.35 µs per byte at
those rates. The bound still counts HT blocks, so a change to what a block may
cost is checked by the same arithmetic as Part 1, and `WorkLimit::Raised` and
`Unlimited` mean the same for both.

The rate of an HT sample-pass was measured against the one the bound uses
for Part 1 (3.3 ns where a pass finds little to code, 7 to 8 ns on the
slowest data). `htbomb` in `tests/work_limit.rs` builds the HT shape of the
`t1bomb` above: no wavelet level, every 64x64 code-block included with all
three passes, the 2-byte cleanup segment `0xF2 0x00` (the shortest that
decodes) and a 1-byte refinement segment. Release build, a shared and loaded
machine:

| Shape | Size | Sample-passes | Share of the bound | This decoder | OpenJPEG 2.5.0 |
| ----- | ---- | ------------- | ------------------ | ------------ | -------------- |
| `htbomb`, 1024x1024 (committed) | 1.3 KB | 3.1e6 | 4.7% (the floor) | 21 ms | 4 ms |
| `htbomb`, 8192x8192 | 79 KB | 2.0e8 | 7.7% | 1.40 s | 0.29 s |

That is 6.8 to 7.1 ns a sample-pass, as slow as Part 1's slowest data. Random
HT segments that decode (20000 per shape, 3 passes, minimum of 5 runs of each
block) cost a mean of 6.4 ns a sample-pass over 64x64 blocks and 5.8 to 6.0 ns
over 1024x4 and 4x1024, and at worst 10.3, 10.0 and 9.4. A 1x1024 block costs
a mean of 7.7 and at worst 13.7, its per-block set-up being a larger share.
Per byte, the worst HT file spends 2600 × 13.7 ns, about 0.036 ms a byte,
against the 0.25 ms a byte the bound allows for Part 1. This decoder takes
about 5 times as long as OpenJPEG on these files.

`the_ht_bomb_spends_a_small_share_of_the_tier1_bound` (in
`src/tier1/work_bound_tests.rs`) asserts the committed file's work and share,
`an_ht_bomb_decodes_at_the_default_bound` (in `tests/work_limit.rs`) that it
decodes at the default as OpenJPEG decodes it, and
`the_large_ht_bomb_decodes_at_the_default_bound` (ignored) the 8192x8192 row.
No file is refused by the bound for its HT blocks, so there is no public-API
test of such a refusal;
`every_committed_file_decodes_far_below_the_tier1_work_bound` measures every HT
corpus file against it with the others.

## Incremental decoding

`IncrementalDecoder` holds a refine to the packet bound of a decode of its
bytes on its own, not cut by what earlier refines spent. The code-block bound
is shared: a refine gets what earlier refines left of it, and a refine that
runs out waits for more bytes. Walks that read a tile from the start again
(tiles not kept, and walks started again or built once there is room) are
held, over all the refines, to four times that packet bound, five at most
counting the walk that crosses it, and the bound follows `packet_work_limit`,
with none under `WorkLimit::Unlimited`. `finish` is one more decode under its
own bounds. See
[incremental-decoding.md](incremental-decoding.md#work-and-memory).

### Measured figures of the incremental decoder

The rustdoc of `IncrementalDecoder`, `IncrementalDecoder::header` and
`IncrementalDecoder::refine` states the bounds. These are the measurements
behind them, with the setup each was measured on. Each is given in full in
the section it links to; they are gathered here so the rustdoc can link to
one place.

- **Walks kept for a short file.** A file of 1228 bytes that declares a
  16384 x 16384 image, in 64 tiles of 4 x 4 code-blocks with every packet
  empty, holds no walk between calls: each tile's walk is about 10 MiB, past
  the 1 MiB the bytes give
  ([incremental-decoding.md](incremental-decoding.md#work-and-memory)).
- **What `header` keeps for the tiles.** About 140 bytes for each tile
  counted under its own header, and up to 9 bytes for each other tile
  ([Code-blocks and precincts per tile](#code-blocks-and-precincts-per-tile)).
- **The kept parse of the main header.** About 80 bytes for each component
  plus the steps and precinct sizes of its overrides: 8.7 MB for 16384
  components each with a `COC` of 33 precinct sizes, a 97-step `QCC` and an
  `RGN`. A later call with nothing new fed on a main header of 16.8 MB of
  `PPM` data allocates 25 bytes in about 2 µs, measured in a release build
  with a counting allocator (the table in
  [Code-blocks and precincts per tile](#code-blocks-and-precincts-per-tile)).
- **The boxes before the codestream.** A later call takes about 2.4 µs with
  2 million empty `free` boxes before the codestream. With 100000 `xml `
  boxes and a `cmap` too short for its 1024-entry palette, a repeat call fed
  8 to 70 bytes into the `jp2c` box gives the error again and allocates 328
  bytes (`tests/header_box_fault_repeat_alloc.rs`). A call goes over the kept
  records of the header boxes at about 0.5 ns each: 50 µs for 100000 `bpcc`
  children of a `jp2h`. Measured on a JP2 file of one 4 x 4 tile, cut 3
  bytes before its end, at a 1-minute load of about 1 (the table in
  [JP2 box records](#jp2-box-records)).
- **The output channels.** With 16384 output channels a header holds 320
  KiB, and a call allocates 655 KB with raw channels. With a `cdef` of 16384
  entries a call allocates at most 2.47 MB under `Srgb` with all labeled
  color (2.21 MB when only 3 are), and 1.59 MB under the default `AsCoded`.
  Under `Srgb` with a `cdef` that labels all 16384 channels as color, each
  call takes about 1.4 ms (0.8 ms under `AsCoded`). A palette's 255 columns
  take 6.5 KB ([JP2 box records](#jp2-box-records)).
- **Boxes after the codestream.** Fed 4 KiB at a time, a last `xml ` box of
  length 0 of 16 MiB takes 6 to 14 ms over 4097 calls, one to a few reads of
  the file, most of it the calls' own cost of about 2 µs each. A million
  8-byte `xml ` boxes take 37 to 75 ms over 2049 calls, under one read of the
  file (`tests/incremental_header_cost.rs`, at 1-minute loads of 3 to 9). The
  same million boxes keep 25.8 MB in the lists, 3.1 bytes for each byte of
  them, and a million 9-byte boxes 2.7, fed 4 KiB or one box at a time
  (counted by a test allocator, release build, at a 1-minute load of about
  9). A call with nothing new fed peaks at 56 bytes allocated, and the
  header it returns holds 44 bytes of its own for the lists
  (`tests/incremental_header_list_alloc.rs`; see
  [incremental-decoding.md](incremental-decoding.md#what-the-decoder-keeps)).
- **The kept tile-part walk.** On a window of 1530 tiles of the 235 MB file
  of 16.7 million tile-parts in
  [Code-blocks and precincts per tile](#code-blocks-and-precincts-per-tile),
  calls after each 256 KiB fed take 66 ms in all. With tile 0 refused and
  read alone (`Region::Tile(0)`), calls after each 1 MiB fed take 170 ms,
  and 1.8 ms with tile 1's own header at fault as well
  (`tests/incremental_header_cost.rs`).
- **A refine on a large main header.** On a main header of 16.8 MB of `PPM`
  data (4.19 million empty records), a refine that decodes takes about 64
  ms and allocates about 64 KB (31 KB peak). One that only waits for the
  bytes to double allocates nothing and takes under 1 µs
  ([incremental-decoding.md](incremental-decoding.md#work-and-memory)).

## Bounds removed by a cheaper parse

### Tile header cost

A tile's header is the main header with the tile's own COD, COC, QCD, QCC,
RGN and POC markers laid over it. Resolving one is sized by the component
count, up to 16384, and a codestream can hold 65535 tiles. Resolving every
tile's header up front cost tiles × components, before any check ran (#256).

The parse checks each tile's markers against the main header without
resolving a header, in time proportional to the tile's own markers. A
component the tile names in a COC or QCC is checked on its own. A tile COD
or QCD lands on every other component, so it is checked once, against the
most demanding of them: the fewest QCD steps under a tile COD, the most
levels under a tile QCD, and a count of each wavelet. Only a tile found at
fault is resolved in full, so the error reads as it always did.
`the_quick_tile_check_agrees_with_the_full_resolution` (in
`src/codestream/tests.rs`) checks that the two
agree on 20000 random main and tile headers, with up to 32 levels, 97 step
entries and 300 components, and
`the_quick_tile_check_agrees_with_the_full_resolution_from_the_bytes` on
5000 written as codestreams of two tile-parts, a POC in either.

At decode, a tile with no markers runs under the main header, borrowed. A
tile with markers is resolved in full, sized by the component count, and
the decode then spends at least that much on its components. A
tile-component that holds a sample has a packet, a byte of the file, and
one that holds none costs steps of the packet work bound
([Tile-components with no sample](#tile-components-with-no-sample)), so
tiles × components is bounded for a file that decodes. TLM entries are
checked and dropped, since nothing reads them. Measured on release builds
(`scripts/gen-tile-header-fixtures.py --big`):

| Shape | Size | Before #256 | After #256 | OpenJPEG 2.5.0 |
| ----- | ---- | ----------- | ---------- | -------------- |
| 4096 tiles of 16384 components | 110 KB | 2.2 s | 3 ms | fails to read the header, 10 ms |
| 128x128 tiles of 16384, heavy header | 295 KB | 63.9 s | 9 ms | 22 s, 55 GB |
| 65025 tiles of 16384 | 1.0 MB | 45.8 s | 17 ms | 25 s, 55 GB |
| The same, a COD and a QCD in every tile | 2.3 MB | 78.8 s | 26 ms | |
| 65025 tiles, 1 MB of TLM entries, decodes | 2.0 MB | 13.2 s | 56 ms | 0.34 s |
| 65025 tiles, 4 MB of TLM entries, decodes | 5.2 MB | 85.5 s | 63 ms | 0.35 s |

The first two hold no sample of any component but the first, so they are
refused with `SIZ` (`Error::Marker`) since #595; the 3 and 9 ms figures are
from before, when they were refused at tile 0. In the next two each of
those components holds one sample, in the last tile, and they are refused
by the packet work bound in 0.3 to 0.5 s
([Tile-components with no sample](#tile-components-with-no-sample)); the
17 and 26 ms figures are from before #595, when they too were refused at
tile 0. The OpenJPEG figures for the 16384-component shapes are from #256.
