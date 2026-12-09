# Where this decoder departs from OpenJPEG

This page records every known place where this decoder and OpenJPEG 2.5.0 give
a different answer on the same file, or where this decoder reports something
OpenJPEG does not. Each entry starts with the same summary: what this decoder
does, what OpenJPEG does, what the standard says, which rule decides the case,
the tests and fixtures that pin it, and the issue and date of the decision
where one is recorded. The evidence follows.

The rules are the three in
[correctness.md](correctness.md#when-the-oracle-and-the-standard-disagree):
rule 1 follows the standard, rule 2 gives the error correction a user would
expect (OpenJPEG is usually the guide), and rule 3 returns an error rather than
a wrong image.

"OpenJPEG" means OpenJPEG 2.5.0. Every OpenJPEG source line cited here
(`t1.c:2061`, say) is from tag v2.5.0, commit `a589155`, under
`src/lib/openjp2/` for the library and `src/bin/` for `opj_decompress`. The
oracle binary is Ubuntu's 2.5.0-2ubuntu0.5 build. Where it is known to differ
from the tag, the entry says so ([chroma
replication](srgb-output.md#row-12-sycc-is-converted)). The version named
here changes only in the release that adopts a newer OpenJPEG's behavior
([the stability page](stability.md#decoded-output) says when that can be a
patch release).

Three other pages hold departures of their own:
[resource-bounds.md](resource-bounds.md) (files past the sample limit or a work
bound, which OpenJPEG decodes if it can allocate them; each bound has an option
that raises it) and [srgb-output.md](srgb-output.md) (sYCC with the IEC
constants, rounded, color channels picked by their `cdef` labels, and every
refusal under `ColorOutput::Srgb`).

## Index

| Entry | This decoder, against OpenJPEG | Rule |
| ----- | ------------------------------ | ---- |
| [The inverse 9/7's high-pass scale](#the-inverse-97s-high-pass-scale-2k) | exact `2/K`; small gap on 9/7 detail bands | 1 |
| [More than 999 layers](#more-than-999-layers) | decodes; OpenJPEG refuses or returns a wrong image | 1 |
| [A `Psot = 0` codestream followed by a box that ends in `FF 90`](#a-psot--0-codestream-followed-by-a-box-that-ends-in-ff-90) | decodes; OpenJPEG fails | 1 |
| [A header box at the top level before `jp2h`](#a-header-box-at-the-top-level-before-jp2h) | ignored; OpenJPEG reads it after an unknown box | 1 |
| [Bypass under a maxshift](#bypass-under-a-maxshift) | switches to raw coding where D.6 says; OpenJPEG `SPrgn` planes late | 1 |
| [Segmentation symbols](#segmentation-symbols) | checks the symbol; OpenJPEG never does | 3 |
| [A tile-part POC overrides the main header's](#a-tile-part-poc-overrides-the-main-headers) | replaces; OpenJPEG appends | 1 |
| [COC and QCC apply wherever they sit in the header](#coc-and-qcc-apply-wherever-they-sit-in-the-header) | by marker class; OpenJPEG by position, so a later COD or QCD wipes them out | 1 |
| [Code-block contributions of zero bytes](#code-block-contributions-of-zero-bytes) | refuses a wrong symbol from an empty terminated segment | 3 |
| [Stricter than the oracle on non-conforming streams](#stricter-than-the-oracle-on-non-conforming-streams) | refuses; OpenJPEG warns, reads on or invents values | 3 |
| [Packets a POC sequence leaves out](#packets-a-poc-sequence-leaves-out) | refuses; OpenJPEG decodes them empty | 3 |
| [Encoder mistakes OpenJPEG corrects](#encoder-mistakes-openjpeg-corrects) | corrects as OpenJPEG does; refuses mixed counts, differing restatements, and MCT on components that differ in depth or sign | 2 |
| [Partial decode](#partial-decode) | with `strict` off: cut packets, POC gaps, packed-header overruns, cut tile-part headers and a tile with more tile-parts than `TNsot` handled differently | 1, 3 |
| [Signed 32-bit components](#signed-32-bit-components) | decodes; OpenJPEG refuses | 1 |
| [HT placeholder passes](#ht-placeholder-passes) | decodes; OpenJPEG refuses or loses sync | 1 |
| [Region of interest on HT code-blocks](#region-of-interest-on-ht-code-blocks) | decodes; OpenJPEG refuses | 1 |
| [Region of interest threshold (Part 1 and HT)](#region-of-interest-threshold-part-1-and-ht) | H.1: region from `q >= 2^s`, and none when `s >= 31`; OpenJPEG from `q >= 2^(s-1)`, and zeroes the block when `s >= 31` | 1 |
| [HT subbands of more than 30 bit-planes](#ht-subbands-of-more-than-30-bit-planes) | decodes when the cleanup plane's shift fits `i32`; OpenJPEG refuses any `Mb > 30` | 1 |
| [MIXED code-blocks](#mixed-code-blocks) | decodes; OpenJPEG refuses the code-block style | 1 |
| [Set stuffing bits in the HT VLC and MagRef streams](#set-stuffing-bits-in-the-ht-vlc-and-magref-streams) | skips the bit; OpenJPEG ORs it into the next byte | 1 |
| [The `NLT` marker](#the-nlt-marker) | refuses as `Unsupported`; OpenJPEG skips it and decodes | 3 |
| [An unknown marker in the main header](#an-unknown-marker-in-the-main-header) | refuses as `Unsupported`; OpenJPEG warns, skips it and decodes | 3 |
| [A tile size that overflows OpenJPEG's tile count](#a-tile-size-that-overflows-openjpegs-tile-count) | decodes one tile; OpenJPEG refuses | 1 |
| [A tile with no sample of a component](#a-tile-with-no-sample-of-a-component) | decodes; OpenJPEG fails some such files, and a reduction that leaves a component no sample | 1 |
| [A reduction checked against the merged levels](#a-reduction-checked-against-the-merged-levels) | decodes a `COD` too short for the reduction when `COC`s raise every component's levels; OpenJPEG refuses at the `COD` | 1 |
| [A `PPM` whose `Nppm`s are all 0](#a-ppm-whose-nppms-are-all-0) | reads the header, and with `strict` off returns the image with the packets reported missing; OpenJPEG refuses the file, as a strict decode does | 1 |
| [Where a `PPM` segment may end](#where-a-ppm-segment-may-end) | refuses a split `Nppm` field, as OpenJPEG does; reads a segment that ends after an `Nppm` or inside a packet header, as OpenJPEG does | 1 |
| [The JP2 box layer](#the-jp2-box-layer) | `ftyp` without `jp2 ` or `jph `, bytes after `Psot = 0`, deep or mixed-sampling palettes, `cdef` labels, `cdef` `Typ` 3 | 1, 3 |
| [The `jp2i` and `uinf` boxes](#the-jp2i-and-uinf-boxes) | read from the standard; OpenJPEG skips them | 1 |
| [The `rreq` box](#the-rreq-box) | read from the standard; OpenJPEG skips it | 1 |
| [The `asoc` box](#the-asoc-box) | its `xml ` boxes reported with their labels, within bounds; OpenJPEG skips it | 1 |
| [Some of the components, under the color transform](#some-of-the-components-under-the-color-transform) | applies the transform; OpenJPEG skips it under `-c` | 1 |
| [sRGB from sub-sampled sYCC in a window](#srgb-from-sub-sampled-sycc-in-a-window) | refuses; OpenJPEG converts the window on its own | 3 |
| [Streams `opj_compress` writes that OpenJPEG then decodes wrong](#streams-opj_compress-writes-that-openjpeg-then-decodes-wrong) | refuses `-TP` with mixed sub-sampling and a stream of over 255 tile-parts; OpenJPEG returns a wrong image | 3 |
| [The image origin under a reduction](#the-image-origin-under-a-reduction) | reports the origin on the reduced grid; OpenJPEG at full resolution | 1 |

None of the box entries changes the samples.

## The inverse 9/7's high-pass scale (`2/K`)

| | |
| - | - |
| This decoder | scales high-pass coefficients by the exact `2/K = 1.6257861…` |
| OpenJPEG 2.5.0 | uses `two_invK = 1.625732422f`, 5.4e-5 short |
| Standard | `1/K` (Table F.4) and the factor 2 of the subband gain (Table E-1) |
| Rule | 1, without the better result rule 1 normally needs |
| Tests and fixtures | `tests/irreversible_16bit.rs`; tolerances on the lossy fixtures; the 9/7 agreement bounds of `tests/conformance_ht.rs` |
| Decided | #104, 2026-11-13 ([decision](https://github.com/D0ubleD0uble/rust-j2k/issues/104#issuecomment-6869324141)) |

This decoder keeps the standard's exact `2/K`, knowing that OpenJPEG's
constant scores up to 0.72% lower MSE against the ISO references. No option
selects OpenJPEG's constant, so the small gap against OpenJPEG on multi-level
9/7 detail bands is permanent.

The standard scales the high-pass samples by `1/K`, and the subband gain
(Table E-1) adds a factor of two, so a high-pass coefficient is scaled by
`2 · (1/K) = 1.6257861…`. This decoder applies that whole factor in the
inverse 9/7 (`inverse_9_7` in `src/dwt.rs`). OpenJPEG's decoder also folds the
factor of two into the transform, but with an approximate constant:

```c
/* tcd.c:1003-1008 */
/* BUG_WEIRD_TWO_INVK (look for this identifier in dwt.c): */
const OPJ_INT32 log2_gain = (!isEncoder && l_tccp->qmfbid == 0) ? 0 : ...;

/* dwt.c:3149-3151 */
/* Due to using two_invK instead of invK, we have to compensate in tcd.c */
const float two_invK = 1.625732422f;
```

`1.625732422` is 5.4e-5 (3.3e-5 relative) short of `2/K`. The value is a
leftover from OpenJPEG's first, fixed-point decoder. That decoder (0.8, 2004)
ran the 9/7 transform in fixed point with 13 fractional bits and multiplied by
13318, and 13318/8192 = 1.625732421875. The 2007 floating-point rewrite
(dbeebe72b) kept that value as the literal `c13318 = 1.625732422f`, which is
today's `two_invK`. The `BUG_WEIRD_TWO_INVK` comment in dwt.c says that
`invK` failed OpenJPEG's conformance tests, with MSE and peak errors well
above the accepted values, and that because it uses `two_invK` instead,
tcd.c compensates in the step sizes of the non-LL subbands. This decoder's
dequantization is built around the exact `2/K`, so it needs no such
compensation. `two_invK` is not an error correction OpenJPEG makes on
purpose, so rule 2 does not apply to it.

Both decoders use the nearest `f32` to each lifting constant of Table F.4, so
`two_invK` is the only difference between them. With `two_invK` swapped in,
this decoder is bit-exact against `opj_decompress` on
`issue206_image-000.jp2`, `issue208.jp2`, both `issue559-eci-*` files,
`db11217111510058.jp2` and `jpx_disguised_as_jp2.jp2`, and on a synthetic
sweep at 12, 14 and 16 bits.

The measurements don't all point the same way:

- On near-lossless round trips (`opj_compress -I -n 6 -r 1`, whose forward
  transform uses the exact `K`; 64x64 images, nine patterns, two seeds each),
  this decoder returns the encoder's input more closely than `opj_decompress`
  in 18 of 18 cases at 16 bits, 15 of 18 at 14 and 12 of 18 at 12. OpenJPEG is
  closer, by a small margin, on smooth gradients and a random walk. At `-r 4`
  and `-r 20`, where quantization error dominates, the comparison is mixed and
  the margins are negligible. `tests/irreversible_16bit.rs` checks one 16-bit
  case.
- `p0_09` decodes bit-exact against its ISO reference with either constant, so
  it does not decide the question.
- On the lossy conformance entries the ISO references lean slightly the other
  way: OpenJPEG's constant lowers the MSE on 16 of the 26 graded components,
  raises it on 3 and leaves 7 the same. No change exceeds 0.72%, and no peak
  error moves.

The error `two_invK` adds grows with the sample range, so the gap between the
two decoders grows with bit depth.
[How close a decode must be](correctness.md#how-close-a-decode-must-be) gives
the measured gaps, and the lossy fixtures keep their stated tolerances. So a
9/7 fixture graded `tolerance: exact` against OpenJPEG must not carry detail
bands whose values reach a rounding boundary. Grade multi-level 9/7 against the
conformance reference instead, or within a stated tolerance.

## More than 999 layers

| | |
| - | - |
| This decoder | starts a tag-tree node unresolved and reads the inclusion bit, up to the 65535 layers `COD` allows |
| OpenJPEG 2.5.0 | starts every node at 999 (`tgt.c:247`, `opj_tgt_reset`), so at a layer threshold of 1000 or more it skips the bit |
| Standard | B.10.2 |
| Rule | 1 |
| Tests and fixtures | `tests/many_layers.rs` |
| Decided | not recorded |

At a layer threshold of 1000 or more, OpenJPEG takes a code-block not yet
included as included, without reading its inclusion bit, and reads the rest of
the packet header out of step. This decoder starts a node unresolved
(`UNRESOLVED = u32::MAX` in `src/tier2/tagtree.rs`) and reads the bit, as
B.10.2 says.

A file with a code-block first included at layer 999 or later decodes here.
OpenJPEG refuses it ("segment too long (3) with max (0) for codeblock 1998" on
a 2048x2048 file of 1000 layers and two new code-blocks a layer) or returns a
wrong image (a 4x4 image of 1000 layers whose `jp2c` is followed by an `xml `
box gives `[128, 255, 255, 255, 128, 0, ...]` from that box's bytes, where
every sample is 128). Up to 999 layers the two agree bit for bit on the same
files. `tests/many_layers.rs` grades each such file against a twin of the same
code-block data in a few layers, which OpenJPEG decodes, up to the 65535
layers `COD` allows. So OpenJPEG is not an oracle above 999 layers.

## A `Psot = 0` codestream followed by a box that ends in `FF 90`

| | |
| - | - |
| This decoder | decodes: the `jp2c` box holds the codestream |
| OpenJPEG 2.5.0 | reads the tile-part to the end of the file and fails ("failed to decode image") |
| Standard | the `jp2c` box holds the codestream |
| Rule | 1 |
| Tests and fixtures | none specific to this case; `tests/psot_zero.rs` covers the box end |
| Decided | not recorded |

The file is a single-tile codestream whose last tile-part has `Psot = 0`, in a
`jp2c` of the right length, followed by a box whose last two bytes are
`FF 90`. When such a codestream ends at its box is set out under
[`Psot = 0` at the end of `jp2c`](#psot--0-at-the-end-of-jp2c).

## A header box at the top level before `jp2h`

| | |
| - | - |
| This decoder | always ignores it |
| OpenJPEG 2.5.0 | reads it after any unknown box |
| Standard | header boxes belong inside `jp2h` |
| Rule | 1 |
| Tests and fixtures | `header_boxes_misplaced_before_jp2h_are_ignored` in `src/jp2/tests.rs` |
| Decided | 2026-11-11 |

Such a `colr`, or another header box, is always ignored, since the standard
puts them inside `jp2h`. OpenJPEG reads it after any unknown box: its
`JP2_STATE_UNKNOWN` is `0x7fffffff` (`jp2.h:80`), and ORing it into the state
flags (`jp2.c:2335`) marks every state as reached, so the `HEADER` test
passes. The code warns that such a box "will be ignored" (`jp2.c:2332`), and
then reads the next one; it is a mistake, not a rule.

## Bypass under a maxshift

| | |
| - | - |
| This decoder | switches to raw coding where D.6 says, counted from the first coded plane `top` |
| OpenJPEG 2.5.0 | switches `SPrgn` planes late, and so decodes its own encoder's output wrong |
| Standard | D.6, Table D.9, H.2 |
| Rule | 1 |
| Tests and fixtures | `tests/roi_bypass.rs`, `tests/fixtures/roi_bypass/` |
| Decided | #258; recorded 2026-11-11 (#226) |

An RGN marker segment with the maxshift method (`Srgn = 0`) shifts a
component's region-of-interest coefficients up by `SPrgn` bit-planes. Under
the bypass code-block style, a code-block's significance and refinement passes
switch to raw coding from its fifth coded bit-plane on (D.6, Table D.9),
counted from its first coded plane. Under an RGN maxshift the shifted planes
are coded planes (H.2): the first one is `top = Mb + SPrgn - zero_bit_planes`.
Tier-2 splits the segments by pass count (10 passes, then 2, 1, 2, 1, …),
which agrees with that count. This decoder counts from `top`
(`src/tier1/ebcot/passes.rs`, `decode_block`).

OpenJPEG's decoder starts at the same plane, `bpno_plus_one = roishift +
cblk->numbps` (`t1.c:1990`), but tests `bpno_plus_one <= cblk->numbps - 4`
(`t1.c:2061`, `opj_t1_decode_cblk`). `cblk->numbps` leaves the shift out, so
the switch comes `SPrgn` planes late and the decoder MQ-decodes segments that
were written raw. Its own encoder counts from the first plane it codes
(`bpno < cblk->numbps - 4`, `t1.c:2473` in `opj_t1_encode_cblk`), which is the
plane the decoder calls `top`. So `opj_compress -ROI` with any bypass style
writes a stream that `opj_decompress` 2.5.0 decodes wrong.

The encode is lossless, so the source image is the reference. A sweep of
`opj_compress -i source.pgm -n {1,3,6} -ROI c=0,U={1,3,7,12} -M m` over `m` in
{0, 1, 3, 5, 9, 17, 33, 49, 63} (108 encodes of
`tests/fixtures/roi_bypass/source.pgm`):

| Decoder | Equal to the source |
| ------- | ------------------- |
| `opj_decompress` 2.5.0 | 12 of 108: the `-M 0` encodes only |
| this decoder, counting like OpenJPEG | 12 of 108; 60 wrong, 36 errors |
| this decoder, counting from `top` | 108 of 108 |

Without a maxshift both counts are the same, so no other fixture changes.
`tests/roi_bypass.rs` pins four of these encodes (`-M 1`, `5`, `33`, `17`, at
`U=3`, `-n 3`) against the source; provenance is in
`tests/fixtures/roi_bypass/README.md`.

The decoder rule has been in OpenJPEG since the initial import (2ad6a977,
2003, `libopenjpeg/t1.c`: `bpno = roishift + cblk->numbps - 1` and
`bpno <= (cblk->numbps - 1) - 4`). `git log -L` on the line shows only
renames, reformatting and sign-conversion fixes since, with no commit that
gives a reason. The encoder's rule is from the same import; the 2017 bypass
and termination fixes (81c53117, upstream #674) changed the encoder's
termination and left the decoder's raw decision alone. No upstream issue or
pull request covers ROI with bypass. Upstream ROI has no tests (#1035, "Add
unit tests for ROI feature", open since 2017). Its encoder shifts no
coefficients: `-ROI` only signals `SPrgn`, so the decoder reads every nonzero
coefficient of the component as region of interest (#1036, open). The rule
reads as an oversight, not a choice, so this decoder follows the standard.

## Segmentation symbols

| | |
| - | - |
| This decoder | checks the `1010` symbol where the segment's own bytes decide it, and on every terminated cleanup pass |
| OpenJPEG 2.5.0 | never checks it (the comparison is commented out, `t1.c:1353-1357`) |
| Standard | D.5 makes the symbol an error-detection aid |
| Rule | 3 |
| Tests and fixtures | `cblksty_segsym_lossless`, `cblksty_segsym_truncated`, `roi_bypass_m33` |
| Decided | not recorded |

Under the `segmentation symbols` style each cleanup pass ends with four
decisions that spell `1010` (D.5). This decoder checks the symbol, but not
everywhere:

- A wrong symbol is a `Codestream` error while the MQ decoder has read only
  the segment's own bytes. Those bytes then decide the symbol, so they are
  corrupt.
- On a terminated cleanup pass a wrong symbol is an error even past the end.
  Its length is exact, and the MQ termination makes the codeword decode
  correctly from the fill. The terminated cleanups are the ones
  `opj_t1_enc_is_term_pass` (`t1.c:2374`) terminates: every pass under
  `restart`, the block's last cleanup (plane 1 at this decoder's double scale),
  and under bypass every cleanup from the fourth coded plane down
  (`bpno - 1 <= raw_from` in `decode_block`, so counted from `top`, maxshift
  included). Predictable termination changes how a pass is terminated, not
  which.
- On any other cleanup pass, once the decoder has read past the end of the
  segment, a wrong symbol decodes. Rate control cuts such a pass at an
  estimated length: `opj_compress` uses the bytes written so far plus three
  (`opj_t1_encode_cblk`), which can be a few bytes short. The decoder then
  reads the symbol from the `0xFF` fill and gets `0b1001`.

The last-cleanup rule holds for encoders that shift the region's coefficients
as H.2 describes. `opj_compress -ROI` shifts none, so its last terminated
cleanup lands at plane `SPrgn + 1`, not 1, and the last pass of such a stream
goes unchecked. A lossless `-M 32 -ROI c=0,U=3` stream accepts 134 single-bit
flips as wrong images that checking every symbol refuses; OpenJPEG decodes all
of them too, and no valid stream is refused. Treating plane `SPrgn + 1` as
terminated would refuse a standard maxshift encoder whose output is rate-cut at
that plane, so it is not done.

"Past the end" is `MqDecoder::ran_past_end`: the code register has taken in a
byte the decoder synthesized. It is set by the read that moves the byte
pointer to the segment length, or by the marker test after a final `0xFF`.
That is the first read of fill, and it can come up to about 16 code bits
before any decision depends on fill, so the flag errs early. It is often set
by the end of a segment even in an intact stream, because the MQ decoder
reads ahead. So on an unterminated pass the check mostly catches damage in the
earlier passes of a segment, not in its last one.

The rule rests on 459 random `opj_compress -M 32|m -r ...` encodes, with `m`
from bypass, reset, restart, vertically causal and predictable termination,
layer counts from one to three, and 5/3 and 9/7. Checking every symbol, the
decoder refused 10. With the rule above it refuses none, nine of the ten match
`opj_decompress` exactly, and the tenth (9/7) is within 1. A second run of
1,664 encodes (1,350 with `-r`, 314 with `-ROI`, the same style mix) refuses
none either, and every sample mismatch with `opj_decompress` is explained:
9/7, the sYCC-to-RGB conversion `opj_decompress` applies to three components
with sub-sampled chroma, or OpenJPEG's own maxshift + bypass bug
([Bypass under a maxshift](#bypass-under-a-maxshift)).

Single-bit flips (`0x01`, `0x10`, `0x80`) of every body byte of
`cblksty_segsym_lossless` and `roi_bypass_m33` are refused and accepted
exactly as when every symbol is checked. Tolerating fill on every cleanup
outside `restart` would have accepted 250 more of the 2,580
`cblksty_segsym_lossless` flips, 229 of them decoding to a wrong image. A
narrower rule, which tolerated fill on the block's last decoded pass only,
refused one of the ten: in a two-layer encode the cut pass was followed by
passes with no bytes of their own. `cblksty_segsym_truncated` pins one such
encode. Its provenance is in `tests/fixtures/README.md`.

One case has no fixture: a background code-block (`zero_bit_planes` at least
`SPrgn`) under a maxshift with bypass. `opj_compress -ROI` makes the whole
component the region, and no conformance file has RGN with bypass. That case
rests on the standard and the model of `opj_t1_enc_is_term_pass` only: all 64
`-M` styles over first coded planes 0 to 39 agree with it.

## A tile-part POC overrides the main header's

| | |
| - | - |
| This decoder | a POC in a tile's first tile-part replaces the main header's for that tile |
| OpenJPEG 2.5.0 | appends the tile-part's volumes after the main header's |
| Standard | A.6.6, B.12.3 |
| Rule | 1 |
| Tests and fixtures | `tests/poc_precedence.rs`, `tests/fixtures/poc_precedence/` |
| Decided | #269 |

A.6.6 orders the markers that set a tile's progression, "Tile-part POC > Main
POC > Tile-part COD > Main COD", "where the 'greater than' sign, >, means that
the greater overrides the lessor marker segment". It also says a tile's POC
"must appear in the first tile-part header of that tile". B.12.3 says the
same: "The COD progression order and the main header POC marker segment (if
there is one) are overridden." So a tile whose first tile-part has a POC walks
only its own volumes, accumulated over all its tile-parts in order, and a tile
without one walks the main header's. This decoder does that
(`resolve_tile_header` in `src/codestream/mod.rs`).

OpenJPEG copies the main header's coding parameters into each tile, POC
volumes included (`opj_j2k_copy_default_tcp_and_create_tcd`), and
`opj_j2k_read_poc` then appends a tile-part's volumes after the ones already
there (`l_old_poc_nb = l_tcp->POC ? l_tcp->numpocs + 1 : 0`, `j2k.c:3563`). A
tile with both walks `[main volumes, tile volumes]`, and the walk takes each
packet from the first volume that reaches it, so the main volumes decide the
order of every packet they cover.

`scripts/gen-poc-precedence-fixtures.py` encodes a 24x16, three-component,
three-layer image losslessly with `opj_compress -POC
T1=0,0,3,1,3,CPRL/T1=1,0,3,3,3,RLCP`, which writes the two volumes in the
tile-part header. `opj_decompress` 2.5.0 round-trips that file exactly. The
script then adds a main-header POC of one LRCP volume over resolution 0, every
component and every layer. LRCP and CPRL order resolution 0's nine packets
differently, so only the tile-part POC describes the packets as written.

| Decoder | `poc_main_and_tile.j2k` and `poc_main_and_split_tile.j2k` |
| ------- | ---------------------------------------------------------- |
| `opj_decompress` 2.5.0 | no error; 380, 383 and 384 of 384 samples wrong per component |
| this decoder, appending | `Codestream`: 114 bytes left after the last packet |
| this decoder, overriding | equal to the source |

The split file puts the second tile volume in its own POC in the second
tile-part header. `tests/poc_precedence.rs` grades both against the source;
provenance is in `tests/fixtures/poc_precedence/README.md`. No conformance
file or other committed fixture has a POC in both the main header and a
tile-part header, so none of them changes.

A tile whose first tile-part has no POC, but a later one has, breaks A.6.6.
Its first packets can only have followed the main header's order, so this
decoder reads it as OpenJPEG does: the main volumes, then the tile's. The
32-volume budget counts both. `poc_main_then_later_tile_part.j2k` is such a
file, and both decoders return the source. So this decoder differs from
OpenJPEG only on files that follow A.6.6.

The coverage check ([Packets a POC sequence leaves
out](#packets-a-poc-sequence-leaves-out)) reads the same list the walk does.
`poc_tile_leaves_out_packets.j2k` has a main POC that covers the tile and a
first-tile-part POC that leaves out two resolutions; it is refused as
`Codestream`, where OpenJPEG walks the main volume and returns a wrong image.

OpenJPEG's initial revision (2ad6a977, 2003) already read tile-part POCs, and
it *replaced*: `j2k_read_poc` wrote from index 0 and set
`numpocs = numpchgs`, and every SOT re-copied the default tcp. OpenJPEG 0.8
(4be82998, 2004) added two things in one commit: a `tcp->first` guard, so the
default tcp is copied into a tile once rather than at every SOT, and the
append (`old_poc = tcp->POC ? tcp->numpocs+1 : 0`). The append lets the POCs
of a tile's tile-parts build one list, which B.12.3 allows. The main header's
volumes ending up in that list is a side effect of the copy-once seed. The
append was carried into the v2 reader (1d45d751, 2008) and since then only
renamed, reformatted (563bd849) and given the `J2K_MAX_POCS` constant
(b8c4b450). No commit gives a reason, and no upstream issue covers a main and
a tile-part POC together. OpenJPEG's encoder never writes both kinds: it
writes a main-header POC only for the 4K cinema profile
(`opj_j2k_write_poc`), and a tile-part POC only outside the cinema profiles
(`opj_j2k_write_first_tile_part`). So its own files decode the same under
either rule. The append reads as an oversight, not a choice, so this decoder
follows the standard.

## COC and QCC apply wherever they sit in the header

| | |
| - | - |
| This decoder | a COC or QCC applies to its component whether it comes before or after the COD or QCD of the same header |
| OpenJPEG 2.5.0 | resolves by position; a COD or QCD copies component 0's values over every component, so it wipes out the COCs and QCCs before it |
| Standard | A.6.1, A.6.2, A.6.4, A.6.5; Figure A.3 |
| Rule | 1 |
| Tests and fixtures | `tests/override_order.rs`, `tests/fixtures/override_order/` |
| Decided | #338 |

A.6.1 and A.6.4 rank the markers by class (A.6.2 and A.6.5 say a COC or QCC is
"for the specific component"): a tile-part COC outranks a tile-part COD, which
outranks a main-header COC, which outranks a main-header COD, and likewise for
QCC and QCD. The ranking is between classes, not between positions in a header,
and Figure A.3 fixes only SOC first and SIZ second, so nothing says a COC must
follow the COD. So a COC placed first still overrides a COD that follows. This
decoder reads a header's markers into one set, then lays them over each
component with the COD and QCD first and the COC, QCC and RGN after
(`Overrides::lay_over` in `src/codestream/mod.rs`).

OpenJPEG applies each marker as it reads it. `opj_j2k_read_cod` ends by calling
`opj_j2k_copy_tile_component_parameters` (`j2k.c:2767`) and `opj_j2k_read_qcd`
ends with `opj_j2k_copy_tile_quantization_parameters` (`j2k.c:3089`). Both copy
component 0's parameters to every other component of the tile (or of the default
tile, in the main header). A COD that follows a COC therefore overwrites the
COC. Only a COC or QCC that follows the COD or QCD survives. Writing COC, QCC,
COD, QCD is legal, though OpenJPEG's own encoder writes the COD and QCD first.

`scripts/gen-override-order-fixtures.py` builds four streams from
`multicomponent_lossless.j2k`, each with a COD and QCD that are wrong for every
component and a COC and QCC per component that are right. The `_usual` files
put the COC and QCC after the COD and QCD, and the `_reordered` files before
them, in the main header (`main_*`) and in a tile-part header (`tile_*`).

| File | `opj_decompress` 2.5.0 | this decoder |
| ---- | ---------------------- | ------------ |
| `main_usual.j2k`, `tile_usual.j2k` | the source's image | the source's image |
| `main_reordered.j2k`, `tile_reordered.j2k` | no error; 1152 of 1152 samples wrong | the source's image |

OpenJPEG reports nothing on the `_reordered` files. It decodes with the COD's
selective-bypass style and the QCD's shifted exponents, and gives noise.
`tests/override_order.rs` grades all four against the source's decode.

## Code-block contributions of zero bytes

| | |
| - | - |
| This decoder | accepts passes with no bytes and decodes them from the fill; refuses a wrong segmentation symbol read from the fill of an empty terminated segment |
| OpenJPEG 2.5.0 | decodes both (`opj_mqc_init_dec` with a length of 0) |
| Standard | B.10.7, B.10.7.1, B.10.8, D.4.1 |
| Rule | 3 (the refusal); the acceptance matches OpenJPEG |
| Tests and fixtures | `zero_length_contribution`, `zero_length_contribution_bypass`; `tests/work_limit.rs` for the bound |
| Decided | not recorded |

A packet may include a code-block with coding passes and a length of zero.
B.10.7.1 gives the length as a plain binary number ("The length of a codeword
segment is represented by a binary number of length: bits = Lblock +
⌊log2(coding passes added)⌋") and sets no lower bound. B.10.7 also says how a
contribution can end up empty: "in the event that an 0xFF would have appeared
at the end of a code-block's contribution to some packet, the 0xFF may be
safely moved to the subsequent packet which contains contributions from the
code-block, or dropped if there is no such packet." The B.10.8 header order
reads the length for every included block, with no zero case. D.4.1 says how
such passes decode: "the decoder shall extend the input bit stream to the
arithmetic coder with 0xFF bytes, as necessary, until all symbols have been
decoded."

So the decoder accepts passes with no bytes, in one layer or in every layer
that includes the block. The passes count and fill their codeword segment, so
a later layer's passes and lengths go to the right segment, under `restart`
and `bypass` too. A segment that never gets a byte is decoded from the fill,
as OpenJPEG 2.5.0 decodes it. Until this was settled the decoder refused a
block whose passes never got a byte, which stopped openjpeg-data's
`kodak_2layers_lrcp.j2c` (DCP-Werkstatt) on 2153 such blocks. That file now
reaches the [leftover-bytes refusal](#bytes-left-after-the-last-packet).

One case is still refused. Under segmentation symbols, an empty segment whose
cleanup pass counts as terminated (under `restart`, on plane 1, or from the
fourth coded plane down under `bypass`; see [Segmentation
symbols](#segmentation-symbols)) reads its symbol from the fill, gets a wrong
value, and is refused as `Codestream`. OpenJPEG decodes it. No encoder could
have written that segment: a terminated cleanup ends with a correct symbol in
bytes of its own. So the decoder returns an error rather than an image built
on a segment that cannot be right.

A contribution of zero bytes reads its header bits like any other, and its
passes cost the same against the code-block work bound as passes with bytes.

## Stricter than the oracle on non-conforming streams

| | |
| - | - |
| This decoder | refuses each stream below |
| OpenJPEG 2.5.0 | decodes it, with a warning or none, or with invented values |
| Standard | B.11 (only whole packets may be missing), Table A-33 (POC ranges), G.2 and G.3 (the color transform's wavelet), the step count a decomposition needs, T.814 7.1 and 7.6 (HT cleanup segments), T.814 7.1.5 (HT refinement segments) |
| Rule | 3 |
| Tests and fixtures | the reject matrix in `src/codestream/tests.rs`; `tests/fixtures/partial/tp_r.j2k`; the refusal tests in `src/tier1/ht/tests.rs`; `tests/openjpeg_departures_579.rs` |
| Decided | the interop rules: 2026-11-12, and #269 |

Three tier-2 checks reject streams OpenJPEG decodes with a warning: an `Nsop`
that does not match the packet sequence, a signaled EPH that is missing, and
tile-part bytes left over after the last packet. Two tier-1 checks are of the
same kind: predictable termination on every segment, and a wrong segmentation
symbol read from the fill of an empty terminated segment ([Code-block
contributions of zero bytes](#code-block-contributions-of-zero-bytes)). Each
condition means the packet walk has probably lost its place, and decoding on
risks a wrong image with no error. A typed error never returns a wrong image;
warn-and-continue bets the output on a parse that has already gone wrong.

Three parse-time checks are stricter for a different reason: the field is
malformed, or the codestream is missing data the standard requires and
OpenJPEG fills the gap with invented values. Four checks on HT cleanup
segments and one on HT refinement segments are of the same kind ([HT cleanup
segments](#ht-cleanup-segments), [HT refinement
segments](#ht-refinement-segments)). A color transform over mixed wavelets is
One check is of a third kind: OpenJPEG decodes it to a wrong image with no
warning ([A color transform over mixed
wavelets](#a-color-transform-over-mixed-wavelets)). The entries below give each
one.

### SOP sequence numbers

An `Nsop` that does not match the packet sequence is refused. OpenJPEG never
checks it. ECW JPEG 2000 SDK 6.0 (ERDAS APOLLO GeoCompressor 2021) numbers its
SOP markers out of sequence: jpylyzer-test-files'
`erdas-nullinput-uint8-rgb-null-2tileparts.jp2` is refused with "SOP sequence
number 50 for packet 0, expected 0", and OpenJPEG decodes it.

### A missing EPH

A signaled EPH that is missing is refused. OpenJPEG continues without
consuming one.

### Bytes left after the last packet

Tile-part bytes left over after the last packet are refused with a
`Codestream` error that gives their count. OpenJPEG ignores them. With
`strict` off they are skipped and reported ([Partial decode](#partial-decode)).

`opj_compress` writes two patterns this check refuses:

- Overlapping POC volumes (`-n 1 -POC T1=0,0,1,1,1,LRCP/T1=0,0,1,1,1,PCRL`).
  OpenJPEG's encoder builds a new packet iterator, and so a new include array,
  for each tile-part (`t2.c:248`, `opj_t2_encode_packets`), so it writes the
  packets twice and the file doubles in size. OpenJPEG's decoder skips the
  repeats, ignores the bytes left over, and matches the source. This decoder
  refuses it with a `Codestream` error that counts the bytes left after the
  last packet. A partial overlap (`-r 4,2,1`, layer ranges 2 then 3) is
  refused with a `Codestream` error saying the data of the tile ends before
  its last packet.
- `-TP R` or `-TP C` with empty resolutions (`-F 2,99,1,1,u -n 6 -t 32,64
  -d 22,14 -TP R`). The encoder writes a stray `0x80` byte into each
  tile-part of an empty resolution. This decoder refuses it
  (`tests/fixtures/partial/tp_r.j2k`, refused as `Codestream` under strict
  decoding). OpenJPEG decodes it silently to a different image (117 of 198
  samples differ on the committed fixture), so refusing is the better outcome
  here.

openjpeg-data's `kodak_2layers_lrcp.j2c` (DCP-Werkstatt) has 975304 bytes left
after its last packet, and this decoder refuses the file with a `Codestream`
error that gives that count; OpenJPEG ignores them. With the check turned off,
this decoder's image is within 1 of OpenJPEG's (it is 9/7).

### A tile-part that ends before its last packet

A tile-part that ends before its last packet is refused ("the data of tile T
ends before the last packet"). That is not a desynchronized walk: B.11 lets "any
number of whole packets (in order)" be dropped from the end of a tile, so this
is the strict decode refusing missing data, which partial decode accepts with
the missing packets reported ([Partial decode](#partial-decode)).
openjpeg-data's `Marrin.jp2` (Kakadu 5.2.1) declares two layers, but its one
tile-part's `Psot` covers only the packets of layer 0. OpenJPEG decodes the
packets it finds, with no warning.

### Predictable termination on every segment

Under predictable termination every MQ segment of a code-block must end as the
termination predicts. OpenJPEG checks only the last segment and only warns
(`decode_block` in `src/tier1/ebcot/passes.rs`; see also [Segmentation
symbols](#segmentation-symbols)).

Under `DecodeOptions::max_quality_layers`, the last segment of a block may end
before the encoder terminated it, because the cap dropped its later passes.
That one segment is not checked, since its bytes run past the passes that are
decoded; every earlier segment of the block is whole and is still checked.
OpenJPEG makes no check at all when it decodes fewer layers than the
codestream has.

With `DecodeOptions::strict` off, the same holds where packets are missing:
a block whose precinct has a packet that was not read, was cut, or is one the
`POC` volumes leave out may lack later passes of its last segment, so that
segment is not checked unless it holds all the passes it can (then the next
pass would open a new segment). Every other segment is still checked, so a
damaged whole segment is still an error
(`a_damaged_whole_segment_before_the_data_ends_is_still_an_error` in
`tests/max_quality_layers.rs`). OpenJPEG only warns. Under the default style a
block has one segment, so damage in it goes unreported on a cut prefix, as it
does under a cap: `pterm_cut.j2k` with byte 100 flipped is refused whole and
decodes as its 228-byte prefix.

### Too few quantization steps

A QCD/QCC carrying fewer than the 3·NL + 1 step entries its decomposition needs
is rejected as `Marker`. OpenJPEG zero-fills the missing step sizes and
decodes, reconstructing those subbands at a scale the encoder never used. Its
output is a deterministic guess, not the encoder's image, and this decoder
does not half-decode. The converse stays oracle-matched: extra step entries
are ignored.

### 9/7 with no quantization

The 9/7 wavelet paired with the no-quantization style is rejected as
`Marker`. OpenJPEG derives steps from the style-0 exponents with mantissa zero,
again a guess rather than the encoder's image. The converse stays
oracle-matched: 5/3 with a scalar style decodes, since the reversible path never
reads the mantissas.

### An empty POC volume

A `POC` volume whose resolution, component or layer range is empty
(`REpoc <= RSpoc`, `CEpoc <= CSpoc`, or `LYEpoc = 0`) is rejected as `Marker`.
Table A-33 requires `RSpoc < REpoc`, so such a volume is malformed. OpenJPEG
does not check it, and that volume's packet loops run zero times. A volume that
covers nothing is a corrupt field, not one an encoder would mean.

### CAP and CPF

OpenJPEG reads no field of `CAP` or `CPF` (`opj_j2k_read_cap` and
`opj_j2k_read_cpf` in `j2k.c` are empty). This decoder reads both. It refuses
a `CAP` whose length disagrees with its `Pcap` bits, and a `CPF` that is not
whole 16-bit words, as `Marker`, and a second `CAP` or `CPF` (ISO/IEC 15444-15
A.6 allows one `CPF`) as `Codestream`, as it does a second `SIZ`. It refuses
a `CAP` that signals a part other than Part 15, or more than one HT set per
code-block (MULTIHT), as `Unsupported`, since either can change how the
code-blocks read. Both decoders refuse either marker
in a tile-part header; this one as `Codestream`, as for a misplaced `TLM`.

Both decoders take the block coder from the code-block style. T.814
A.2 and A.3 require `Rsiz` bit 14 and a `CAP` in every HTJ2K codestream, but
OpenJPEG 2.5.0 decodes an HT codestream with its `CAP` removed, with `Rsiz`
bit 14 cleared, or both, to the same samples as the file as made (measured on
`ds0_ht_01_b11` and `ds1_ht_07_b11`). This decoder matches that (rule 2).

Three `CAP` fields bound what follows, and this decoder holds the codestream
to them. A MIXED style or an `RGN` that `CAP` rules out is `Marker`; a
magnitude past the bound is `Codestream`, since it is in the coded data.
`Ccap15` bits 15-14 at `10` (HTDECLARED, T.814 A.3.2) say no code-block style
sets bit 7, so a MIXED style in the main header or a tile-part header is
refused. At `00` (HTONLY), A.3.2's note allows a MIXED style, and every block
of it is read as an HT block. `Ccap15` bit 12 clear says no `RGN` marker is
present (T.814 A.3.4), so an `RGN` in the main header, before or after the
`CAP`, or in a tile-part header is refused. Bits 0 to 4 give the magnitude
bound `B` (A.3.7), and an HT cleanup magnitude at or past `2^B` (or the
per-level bound 8.7.3 gives an irreversible subband) is refused.

OpenJPEG treats the two refusals differently. Past the magnitude bound it
decodes on. An `RGN` on HT code-blocks it refuses ("We do not support ROI in
decoding HT codeblocks", `ht_dec.c:1143`) whatever the `CAP` says, so the two
decoders give the same outcome on the `RGN` case. Grok does not refuse it.
`grk_compress -R c=0,U=8 -M 64 -H 2` (grok 19cbf05) writes an `RGN` with
`Ccap15` bit 12 clear, and `grk_decompress` decodes the file. A file with the
bit set decodes here ([Region of interest on HT
code-blocks](#region-of-interest-on-ht-code-blocks)).

### HT cleanup segments

Five faults in an HT cleanup segment are refused as `Codestream` where
OpenJPEG 2.5.0 decodes the block anyway. Each was measured on a
single-block codestream:

- A MagSgn byte after 0xFF with its stuffing bit set (T.814 7.1.2 calls it
  an error). On a 4x2 block with one zero bit-plane in a subband of 8 and
  the segment `FF DF 39 6F D4 A5 00`, OpenJPEG gives
  `[0, -96, -288, -160, 0, 0, -160, -160]`.
- A MagSgn stream read past its end, beyond the one 0xFF byte implied at
  `Pcup` (7.1.2 calls it an error). OpenJPEG decodes on.
- A VLC stream read past `Pcup` (`importVLCBit`, 7.1.4, calls it an
  error). On a 4x8 8-bit block with four zero bit-planes in a subband of 5
  and the segment `22 AB 7C 68 15 62 00`, OpenJPEG gives 129 at sample 0,
  127 at sample 16 and 128 elsewhere. It decoded 183 of 300 random blocks
  this decoder refuses for this. That block is a row of
  `tests/ht_reject_matrix.rs`.
- A magnitude with more bits than the block codes. Within the exponent bound
  `U_q <= P + 2` it can overflow `i32` when the cleanup plane's shift is
  high, where OpenJPEG wraps it (`-268435456` on the measured block).
- A segment of 65535 bytes or more. 7.1.1 requires `Lcup < 65535`, and
  OpenJPEG decodes a 65535-byte segment.

Both decoders refuse `Scup` outside `2..=min(Lcup, 4079)`, `U_q` above
`P + 2`, and a quad that codes a significant sample outside the block.

### HT refinement segments

A SigProp byte after 0xFF with its stuffing bit set is refused as
`Codestream`; T.814 7.1.5 calls it an error. OpenJPEG 2.5.0 ORs the bit into
the next byte's bits and decodes on. Measured on a single-block codestream: a
4x2 block with one zero bit-plane in a subband of 8, the cleanup segment
`52 70 63 00` and the refinement segment `FF 80`. OpenJPEG gives the same
samples as for `FF 00`, `[224, 176, 176, 176, 80, 176, 176, 176]`.

With valid refinement segments the two decoders agree on these blocks, and
on 1x2 blocks through all three passes, except where a MagRef byte has a set
stuffing bit ([Set stuffing bits in the HT VLC and MagRef
streams](#set-stuffing-bits-in-the-ht-vlc-and-magref-streams)). Both decode a
block's cleanup pass alone when its refinement segment is empty
(`Z_blk = 1`, B.3) or when the cleanup pass codes the block's last bit-plane.

### A color transform over mixed wavelets

`SGcod`'s MCT byte set, and the first three components not all on one
wavelet (a `COC` or tile `COC` moves one to the 9/7 or the 5/3 against the
others). G.2 defines the reversible transform (RCT) for the 5/3 and G.3 the
irreversible one (ICT) for the 9/7, so over a mix neither is defined. This
decoder refuses the file as `Marker`, "the color transform applies but
component 1 uses a different wavelet than component 0", in the main header
or a tile. OpenJPEG decodes it with no warning. It picks the transform from
component 0's wavelet (`tcd.c:2161`), here the integer RCT, and runs it over
component 1's floating-point samples. The image saturates (component 0 holds
only 0 and 255, component 1 only 0 and 128) and matches no RCT, ICT or
no-transform reference: a wrong image, which is why this is rule 3.

Repro, from `tests/fixtures/multicomponent_lossless.j2k`: set the MCT byte of
`COD` to 1, then add a `COC` for component 1 with the 9/7
(`FF53 0009 01 00 02 02 02 00 00`) and a `QCC` with the derived step
(`FF5D 0006 01 41 4000`) after the `QCD`. `opj_decompress` (2.5.0) prints only
`[INFO]` lines, no warning or error, and writes that image. This decoder returns
`Marker`. Pinned by `a_color_transform_over_mixed_wavelets_is_marker` and, for
a tile `COC`, `a_tile_coc_that_mixes_the_wavelets_under_mct_names_the_tile`
(`tests/openjpeg_departures_579.rs`), and in `src/codestream/tests.rs`.

### Two faults in one file

Where a file has two faults, the two decoders can name different ones; both
refuse it. A code-block size past the limit in any COD or COC, main or
tile-part header, is `Marker` when that marker is read, as OpenJPEG refuses
it there. When the same COD or COC also has fewer levels than the
`resolution_reduction` asks for, OpenJPEG reports the reduction and this
decoder reports the code-block size. Matching it would mean passing the
reduction into every COD and COC parse.

### When a real file trips one of these

The stricter checks have a cost in interop: an encoder that produces such a
stream decodes under OpenJPEG and is refused here. No conformance file trips
them. The committed fixtures that do were made to, such as
`tests/fixtures/partial/tp_r.j2k`. The two real files above (the ECW SOP file
and `kodak_2layers_lrcp.j2c`) trip them too, and `opj_compress` writes the two
tier-2 patterns.

Two rules (2026-11-12) decide what happens when a real file needs a check
relaxed. Rule 2 covers only OpenJPEG behavior that is deliberate error
correction; leniency that exists because OpenJPEG never wrote a check goes
behind `strict = false`, with an entry in the report, not into the strict
default. The exception (#269): a lenient reading can stay in the strict
default when the existing checks (the full packet walk, coverage, leftover
bytes) would still catch a wrong guess. So such a file is read with
`strict = false`. `Error::is_strict_only` says when an error is one of these,
which `strict = false` does not refuse and reports where it costs the image,
and the error's message then ends with "with `strict` off this is not
refused". The report says what the damage costs the image the decode returns,
which can be nothing when the damage lies only in data the options skip, such
as the resolutions a reduction drops.

## Packets a POC sequence leaves out

| | |
| - | - |
| This decoder | refuses as `Codestream`, before the packets are read |
| OpenJPEG 2.5.0 | decodes the missing packets as empty |
| Standard | A.6.6, B.6, B.9, B.11, B.12.3 |
| Rule | 3 |
| Tests and fixtures | `tests/fixtures/poc_coverage/` |
| Decided | not recorded |

A.6.6 requires the volumes to define every packet: "In the case where a POC
marker segment is used, the progression of every packet in the codestream (or
for that tile of the codestream) shall be defined in one or more POC marker
segments", and B.12.3 adds that "there will never be the case where a
progression order volume is filled and the next one is not defined". The
volumes are the ones the tile walks: its own when its first tile-part has a
POC, which replaces the main header's ([A tile-part POC overrides the main
header's](#a-tile-part-poc-overrides-the-main-headers)), and otherwise the main
header's and then any later tile-part's. A tile has a packet for every layer,
every resolution each component has (its own `COD` or `COC` level count) and
every precinct of it (B.6, B.9). A precinct or resolution with no code-blocks
still has its packets, which B.9 says must appear as empty packets, so a `POC`
that skips it is refused. A resolution with no precincts on the tile has no
packets and needs no volume. "The layer index always starts at zero" (A.6.6),
so a component's resolution has all its packets only when one volume reaching
the last layer covers it; the check costs `components × (volumes +
resolutions)` steps.

Such a file is not out of the standard in every reading, though: B.11 lets
"any number of whole packets (in order)" be dropped from the end of a tile,
and B.12.3 lets "the last progression order volume in each tile" be
incomplete. A tile whose volumes leave packets out is byte for byte a tile
whose covering volumes had those packets dropped. So this is the strict
decode refusing missing data, as it refuses a tile cut short; partial decode
accepts it, with the missing packets reported. OpenJPEG decodes such a tile
with them empty, and `opj_compress` writes such a file when its `-POC` volumes
do not cover the tile: `-n 2 -POC T1=0,0,1,1,1,LRCP` leaves resolution 1 out,
and OpenJPEG's decode of it has every sample wrong
(`tests/fixtures/poc_coverage/`).

The refusal holds under a `resolution_reduction` too, when the packets left
out are only those of resolutions the reduction discards. That is stricter
than `opj_decompress -r`, which gives the exact reduced image, and it is
consistent with refusing a tile cut short (B.11) at a reduction of 1, which
this decoder already does. Partial decode reports such a tile complete at
the reduction that drops the missing resolutions, and its image there is the
strict decode of a file whose volumes cover the tile.

The check is on the volumes' axes, not on each precinct: a positional order's
sweep can pass over a precinct with mixed sub-sampling ([The tier-2 work
bound](resource-bounds.md#the-tier-2-work-bound)), with or without a `POC`, as
OpenJPEG's encoder and decoder both do, and that is not refused.
`read_header`'s walk of a `Psot = 0` tile does not make the check: the packets
the volumes reach end where they end, so for such a tile in a JP2 file the
codestream ends at its box and the boxes after `jp2c` are reported, as for the
raw codestream, which the decode refuses. 381 `opj_compress -POC` encodes whose
volumes do cover the tile (two or three volumes split by resolution or
component, every order, 1 to 4 components, some sub-sampled, 1 to 3 layers)
decode as before.

## Encoder mistakes OpenJPEG corrects

| | |
| - | - |
| This decoder | corrects three encoder mistakes as OpenJPEG does; refuses the cases the correction would read wrongly |
| OpenJPEG 2.5.0 | corrects them on purpose (a named function, a warning, a fixed issue) |
| Standard | says each file is wrong but not what it means |
| Rule | 2 |
| Tests and fixtures | `tests/encoder_quirks.rs`, the `encoder quirks` block of `src/codestream/tests.rs`; `quirk_*_lossless` in `tests/fixtures/` from `scripts/gen-encoder-quirk-fixtures.py` |
| Decided | #286 |

In each case the standard says the file is wrong but not what it means,
OpenJPEG's correction is deliberate, and the checks that follow still refuse a
file the correction reads wrongly. This decoder departs from OpenJPEG only
where the correction would leave a tile's counts or parameters ambiguous.

### `TPsot == TNsot`

A tile's tile-parts are numbered 0 to N with N declared, so its last part has
`TPsot` equal to `TNsot`. Adobe Photoshop's plug-in writes this. OpenJPEG warns
"Non conformant codestream TPsot==TNsot" and adds one to every count
(`opj_j2k_need_nb_tile_parts_correction`, `j2k.c:9410`, called at
`j2k.c:9701`; its issue 254). Its trigger is copied exactly
(`count_is_one_short` in `src/codestream/mod.rs`): once per codestream,
when the first tile has all the parts it declares, the `SOT` chain is
walked onward, stepping over other tiles' parts by `Psot`, to the next part
of that tile. If that part has `TPsot == TNsot`, every count stated so far
and every count stated after is raised by one. The walk finds nothing at a
marker other than `SOT`, at a `Psot` below 14 on another tile's part, or at
a `Psot` past the end. It is safe because the raised counts are held to the
parts that arrive like any other count, and the parts are still read in
`TPsot` order.

The two decoders differ where the counts are mixed. When the correction is
on, a tile whose own count was right now carries one part fewer than its
count, and is refused as a tile with a missing part ("tile 3 declares 3
tile-parts, 4 with the `TPsot == TNsot` correction, but carries 3").
OpenJPEG decodes it as it decodes a truncated tile, which here gives the full
image. When the first tile to complete is
counted right and a later tile has an extra part, the correction is not
made, and the extra part is refused ("tile 1 tile-part 2 of a declared 2
tile-parts"). OpenJPEG decodes that tile from the parts before it and drops
the last one: 2293 of the 3072 samples then differ from the source. Both
were measured on `quirk_tpsot_tnsot_lossless` with its counts edited.

With `strict` off, a count is advisory, and a tile whose parts differ from
its count gets a `ReportEntry::TilePartCountMismatch`. Its `declared` is the
count the tile's `SOT`s state, and `corrected` says the correction holds the
tile to one part more ("tile 1 declares 2 tile-parts, 3 with the `TPsot ==
TNsot` correction, and 2 were found"). On a prefix, the correction applies
once the prefix holds the whole `SOT` it rests on, which may lie past the
tile the entry is for (`tests/tile_part_count_prefix.rs`).

### A COD, COC, QCD or QCC restated in a later tile-part

A.4.2 puts these in a tile's first tile-part. BAP Image Systems writes the main
header's COD and QCD into every tile-part. OpenJPEG reads them in any tile-part
header (`J2K_STATE_TPH` in its marker table, `j2k.c:1411`) and applies them to
the whole tile; it removed its "one COD per tile" check on purpose so that
files like these decode (`opj_j2k_read_cod`, the `#if 0` at `j2k.c:2688`; its
issue 1043, a BAP bulk-scanner file). Here a later part's marker is accepted
only when it changes nothing in either reading, and is then dropped
(`check_restatement`):

- a COD must equal the tile's COD in force (its own, else the main
  header's), and every component of the tile must already code as it says,
  since OpenJPEG writes a COD over every component. So a tile or main COC
  that differs from the COD makes the restatement a refusal: this decoder
  would keep the COC and OpenJPEG would overwrite it;
- a QCD likewise, against the QCD in force and every QCC;
- a COC or QCC must equal what its component already has.

A marker that differs from the one in force is a `Codestream` error naming
the tile and the marker. OpenJPEG applies it to the whole tile, including the
parts read before it; which values the encoder meant is not in the file, so this
decoder does not guess. An RGN in a later part is still refused, as before. This
is safe because an accepted restatement leaves every value the decode reads as
it was.

### The color transform on one or two components

`SGcod`'s MCT byte set on an image of fewer than three components
(openjpeg-data `123.j2c`). The transform is defined over components 0, 1 and 2
(G.2), so it has nothing to apply to. OpenJPEG says "Number of components (1)
is inconsistent with a MCT. Skip the MCT step." and decodes the components as
coded (`opj_tcd_mct_decode`, `tcd.c:2188`), the only image such a file can
describe. This decoder skips it too (`mct::applies`); before #286 it refused
the file as `Marker`. Three or more components whose sub-sampling or sizes
differ are still refused, as OpenJPEG refuses them (`tcd.c:2067-2119`). Three
that differ only in depth or sign are refused too; OpenJPEG decodes those, so
that refusal is this decoder's own stricter choice (`mct::check_geometry`).

### Real files

Real files, decoded with `opj_decompress` 2.5.0 from their bare codestreams
and compared sample by sample (the files are not committed; their licenses
vary):

| File | Quirk | Result |
| ---- | ----- | ------ |
| openjpeg-data `issue235.jp2`, `issue254.jp2`, `text_GBR.jp2` | `TPsot == TNsot` | bit-exact (5/3) |
| openjpeg-data `issue206_image-000.jp2`, `issue208.jp2`, `issue559-eci-091-CIELab.jp2`; jpylyzer `jpx_disguised_as_jp2.jp2` (and `wrong-number-of-tileparts.jpf`, byte-identical to it) | `TPsot == TNsot` | within 1 (9/7) |
| openjpeg-data `issue559-eci-090-CIELab.jp2` | `TPsot == TNsot` | within 2 (9/7, 16-bit) |
| openjpeg-data `issue390.jp2` | `TPsot == TNsot` | both refuse a later fault |
| openjpeg-data `db11217111510058.jp2` | COD and QCD restated | within 1 (9/7) |
| openjpeg-data `123.j2c` | MCT on one component | bit-exact (5/3) |

`issue559-eci-090-CIELab.jp2` decodes the same, in both decoders, with its
counts edited to be right, so its difference of 2 (740 of 89888 samples of
component 0) is the 9/7 difference at 16 bits, not the correction. Every
other committed fixture and conformance file decodes as it did before.

The difference of 2 comes from the [`2/K`
constant](#the-inverse-97s-high-pass-scale-2k). With both decoders dumping
each stage of every tile-component, the dequantized coefficients agree
bit-for-bit (all 269664 of them), and the first inverse-DWT level is the first
stage that differs: 1121 of its 1134 values, by up to 1.08. The gap grows to
1.91 at the last level, before rounding. With OpenJPEG's `two_invK` in place
of `2/K`, every stage agrees bit for bit and the file decodes bit-exact.

## Partial decode

| | |
| - | - |
| This decoder | with `DecodeOptions::strict` off, takes missing data and leftover bytes and reports them on `Image::report` |
| OpenJPEG 2.5.0 | `opj_decompress -allow-partial` |
| Standard | B.11 (whole packets may be dropped from the end of a tile); A.4.2 (`TNsot` is the number of the tile's tile-parts) |
| Rule | 1 for a cut packet (B.11) and for tile-parts past `TNsot` (A.4.2); 3 for a packed-header overrun |
| Tests and fixtures | `tests/partial_decode.rs`, `src/tier2/partial_tests.rs`, `tests/packed_overrun.rs`, `tests/tnsot_extra_part.rs`; `tests/fixtures/partial/`, `tests/fixtures/poc_coverage/`, `tests/fixtures/packed_overrun/`, `tests/fixtures/tnsot_extra_part/` |
| Decided | #214, #634 |

With `DecodeOptions::strict` off the decoder takes missing data and bytes left
after a tile's last packet, as `opj_decompress -allow-partial` does, and
reports them on `Image::report`. Everything else is refused as when strict. A
strict decode is unchanged: its output and error text match the decoder before
this option on every committed fixture and on the public JP2, J2K and GRIB2
files of the #226 testing round, not committed, at reductions 0 to 3.

The oracle is `opj_decompress -allow-partial`, on the fixtures in
`tests/fixtures/partial/` (`scripts/gen-partial-fixtures.py`, provenance in
that directory's README) and checked by `tests/partial_decode.rs`:

- Prefixes. For a one-tile LRCP codestream of five levels, the shortest
  prefix that `opj_decompress -allow-partial -r r` decodes to the whole
  file's image is, for each r from 0 to 5, the shortest prefix this decoder
  reports complete at r, and both decoders give the same samples for it and
  for the prefix one byte shorter. A strict decode refuses that shorter
  prefix; a partial one reports it complete at r + 1, where its image equals
  the whole file's. Every prefix from the first `SOT` marker on decodes, and
  a prefix the report calls complete at r gives the whole file's image at r.
- Missing tiles are 0 after the DC level shift, as OpenJPEG writes them.
- `Psot = 0` without an `EOC` (`tests/fixtures/psot0/`) matches OpenJPEG.
- Overlapping `POC` volumes, whose duplicate packets leave bytes over,
  decode to the source, as OpenJPEG's do, and report `LeftoverBytes`.
- `-TP R` with empty resolutions decodes to OpenJPEG's image, which is
  not the source: on the committed fixture 117 of 198 samples differ from it.
  The phantom bytes sit at tile-part boundaries and nothing tells them from
  packet data, so the report gives `LeftoverBytes` and the tile counts as
  incomplete at every reduction.

`opj_decompress -allow-partial -d` is not an oracle for a window of a cut
multi-tile codestream: 2.5.0 refuses the file ("Stream too short") even when
the window lies wholly in tiles that are there. `-t` decodes those tiles, and
this decoder's strict-off tile decodes match it bit for bit, with the window
the crop of its tile and a report of only `MissingEoc`
(`a_tile_of_a_cut_codestream_matches_openjpeg_allow_partial` in
`tests/decode_window.rs`, on `tiled_53.j2k` cut at 7000 bytes).

On real files from that outside corpus, not committed: openjpeg-data's
`Marrin.jp2` (a `Psot` that covers one of two layers) and
`kodak_2layers_lrcp.j2c` (975304 leftover bytes) are within 1 of OpenJPEG
(both are 9/7), and GDAL's `small_world_truncated.jp2` (cut inside its tile)
matches it exactly.

`TNsot` is advisory: a count that disagrees with the tile-parts found is
reported and the tile decodes from them. The decode needs the main header
through the first `SOT` marker; a shorter prefix is `Error::Incomplete`, in
either mode, so a streaming caller can tell it from a damaged header.

Partial decode bounds its work like a strict one, with two more charges
against the packet work bound: each tile-component of a missing tile costs
one step, and the end of a tile's data costs 32 steps for each of its
(component, resolution) pairs, with one more for each packet after it.
Without them, a header of a few kilobytes that declares 65535 tiles of 16384
components with none present took 38 s, and a run of empty tile-parts, each
making its tile set up its geometry for no data, took 19 s. With them the
first is refused before any tile is decoded and the second is refused in
under a second (`missing_tiles_are_charged_against_the_work_bound` and
`the_end_of_each_tiles_data_is_charged_against_the_work_bound` in
`tests/partial_decode.rs`). The end-of-data charge falls on every tile whose
data ends, so a prefix cut late in a codestream that interleaves the
tile-parts of very many tiles can be refused with `Error::Limit` though the
whole file decodes: each tile whose later parts have not arrived is charged.
`DecodeOptions::packet_work_limit` raises the bound for such a stream. The
report holds at most five entries per tile-part, plus two.

Five differences from OpenJPEG are deliberate.

### A tile with more tile-parts than `TNsot`

A.4.2 defines `TNsot` as the number of tile-parts of the tile in the
codestream. A tile whose parts outnumber it carries a wrong count, and the
standard does not make the extra parts something to drop or refuse. With
`strict` off, a tile that has more parts than its `TNsot`, even after the
`TPsot == TNsot` correction ([above](#tpsot--tnsot)) has raised the count by
one, decodes from every part found and gets a `TilePartCountMismatch` ("tile 0
declares 1 tile-part, 2 with the `TPsot == TNsot` correction, and 3 were
found"). With `strict` on it is refused ("tile 0 tile-part 2 of a declared 1
tile-part, 2 with the `TPsot == TNsot` correction").

OpenJPEG 2.5.0 warns "Non conformant codestream TPsot==TNsot." and then does
one of two things, the same with and without `-allow-partial`, depending on
whether another tile is still to come:

- The tile is the last one in the codestream: it decodes the first two parts
  and drops the third, exit 0. It stops reading once every tile is decoded, so
  it never reads the third part. On a 32x32 file of three tile-parts, with
  `TNsot` set to 1 on each, 917 of its 1024 samples differ from the image of
  the unedited file.
- Another tile follows (here tile 0 states 1 and tile 1 states 2): it
  refuses with "In SOT marker, TPSot (2) is not valid regards to the previous
  number of tile-part (2), giving up" and "Fail to read the current marker
  segment (0xff90)" ("failed to decode image!").

Here the image from all three parts equals the unedited file's, which is the
source image (the file is lossless), and `opj_decompress` on the unedited
file gives the same samples (`tests/tnsot_extra_part.rs`, on
`tests/fixtures/tnsot_extra_part/`: a file of one tile and a file of two tiles,
each tile of three parts from `opj_compress -TP R`). The first case loses
the extra part as OpenJPEG does when no correction applies (see
[`TPsot == TNsot`](#tpsot--tnsot)).

### A cut packet keeps each code-block's whole layers

When the data ends inside a packet's body, B.11 allows only whole packets to
be dropped, so a cut packet has no meaning of its own. This decoder keeps each
code-block whose contribution to the packet is all there, and for the rest
keeps only the layers before the cut packet, so each code-block decodes as a
codestream truncated after some whole layer would. OpenJPEG 2.5.0 warns
`segment too long`, then drops the code-block whose contribution is cut and
every code-block after it in the packet, with their earlier layers
(`opj_t2_read_packet_data` in `t2.c` empties the block's chunks). The two images
can differ in the code-blocks the cut packet reaches; they agree when those
blocks have no earlier layer, as in a packet of layer 0. The report says the
tile is incomplete either way.
`a_cut_packet_keeps_each_code_blocks_whole_layers` in
`src/tier2/partial_tests.rs` checks each code-block of a cut three-layer packet
against layer-limited walks.

When the data ends inside a packet header, this decoder drops the packet.
OpenJPEG reads the missing header bits as 0 and decodes the contributions
they describe, which can differ from both the packet and its absence.

`every_strict_off_prefix_of_a_pterm_codestream_matches_openjpeg` in
`tests/max_quality_layers.rs` grades every prefix of two layered fixtures
under `predictable termination` against `opj_decompress -allow-partial`. At a
cap of 1 layer every prefix with its tile-part header is bit-exact. With no
cap, 1944 prefixes end inside a packet of layer 1 or later whose code-blocks
hold earlier layers, and 10 inside the header of such a packet; the other
634 are bit-exact.

### Packets a POC leaves out are zero coefficients

A `POC` sequence that leaves packets out (`tests/fixtures/poc_coverage/`)
decodes with those packets empty and reported. At the reduction that drops
them the image matches OpenJPEG's. At full resolution the two differ (1023 of
1024 samples for `poc_res_missing.j2k`) because they fill the gap differently.
OpenJPEG decodes a tile only up to the highest resolution it read a packet of
(`resno_decoded`, `t2.c:518`) and pastes that smaller image into the top-left
corner of a zeroed full-size frame. This decoder sets the missing coefficients
to zero and runs the whole inverse wavelet, so its even-indexed samples are the
reduction-1 image and its largest error against the source is 193, where
OpenJPEG's is 993. Either way the report says the tile is incomplete, with a
`complete_reduction` of `Some(1)`.

### A packed header that overruns its marker

A packet header packed in a `PPM` or `PPT` marker that reads past the end of
the packed bytes is an `Error::Codestream`, with `strict` on or off. Those
bytes are in the main or tile-part headers, which are there whole or not at
all, so running past them is damage, not the data ending. That includes a
header whose last byte is 0xFF with no stuffed byte after it (B.10.1). OpenJPEG
refuses that case too (`opj_bio_inalign`, `t2.c:1323`), but reads the other
missing bits as 0 and decodes with no error; that is not a deliberate
correction, so this decoder refuses (`tests/packed_overrun.rs`, fixtures in
`tests/fixtures/packed_overrun/`). An inline header whose bits run past the end
of the data is the data ending, and the packet adds nothing.

### A tile-part header the input ends inside

With `strict` off, a tile-part header that the input ends inside decodes:
the codestream ends at that tile-part, none of the tile-part is read, and the
report names it as `TruncatedTilePart` with `header_cut` set (and `declared`
`None` when its `Psot` is 0). OpenJPEG 2.5.0 refuses such a file with "Stream
too short", even under `-allow-partial`. This is what lets every prefix of a
file decode as it streams in.

A fault in the header is read as the input ending only when the input ends
inside what the error depends on. For most markers that is the marker
segment the read fails at: a whole segment that is malformed, or a marker
not allowed there, is refused with the error a strict decode gives, as in
the main header. For an unrecognized marker, a Part 2 marker and a reserved
`0xFF30` to `0xFF3F` code, the error depends on the markers after it, which
must reach `SOD` for the code to be taken as a marker (otherwise it is lost
sync). So these stay `Ok` until the input holds the header through `SOD`,
or until those markers break. A longer input then fails at the same marker
with the same error, so a prefix goes from `Ok` to one final error and
never from one error to another. An `EPH`, or another marker not allowed
there, followed by the end of the input is refused at once. OpenJPEG
`-allow-partial` decodes that cut file, but refuses the whole file ("Marker
size inconsistent with stream length"), so the refusal matches the whole
file's result.

A tile-part that ends inside the input, by its `Psot`, is not cut short, so
its header is read no further than its `Psot`. A marker or segment that runs
past it is refused at once, with `strict` on or off, as a `Psot` shorter
than its header (`Error::Codestream`), whatever its fields hold. The header
is read in order, so a bad field in a segment before that one keeps its own
`Error::Marker`, as in OpenJPEG. Only a check made once the header is read
(the quantization steps against the levels, a later tile-part's differing
`COD` or `QCD`) gives way to the `Psot` refusal. The refusal holds for a
segment length damaged to run past the end of an input that ends in an
`EOC`: it is refused, not read as a cut. OpenJPEG 2.5.0 refuses such a
whole file ("Tile part length size inconsistent with stream length"), and
with `-allow-partial` decodes some of them with that as a warning; it
refuses the input cut inside the header ("Stream too short"), and a length
damaged past the end of the input, with or without `-allow-partial`. An
unrecognized, Part 2 or reserved marker within the `Psot` keeps its own
refusal, that the markers after it do not reach `SOD` within the tile-part.

For a tile-part whose `Psot` is 0, a segment whose length runs past the end
of the input is also read as the input ending, even when the file ends in an
`EOC`. OpenJPEG refuses it ("Marker size inconsistent with stream length").
The `Psot` 0 tile-part runs to the end of the codestream, and, as in
OpenJPEG, its last two bytes are not checked to be `FF D9`. A file cut inside
that segment whose last two bytes happen to be `FF D9` looks the same.
Trusting the closing `EOC` here would let a prefix fail where the whole file
does not. The report then has no `MissingEoc`, since the input ends in
`FF D9`.

The `SOT` that starts a tile-part is read the same way. Input that ends
inside its first 12 bytes, the length of a `SOT` with `Lsot` 10, ends the
codestream before that tile-part: no entry names the tile-part, and the
report has `MissingEoc`. OpenJPEG 2.5.0 refuses such a file ("Stream too
short", or "Failed to decode tile" when only the marker code is in), even
under `-allow-partial`. A `SOT` whose `Lsot` is not 10 is
refused as soon as the input holds `Lsot`, with `strict` on or off, with the
error the whole segment gives (`Error::Marker`). That error depends on
`Lsot` alone, so the refusal also holds for an `Lsot` that runs past its
`Psot`, or past the end of an input that ends in an `EOC`. OpenJPEG refuses
such a whole file too ("Error reading SOT marker", or "Marker size
inconsistent with stream length" where `Lsot` runs past the end).
`tests/long_sot_cut.rs` checks these on every prefix.

`tests/tile_part_header_cut.rs` checks each case, on prefixes of a tiled
fixture with a fault put in its last tile-part (`Psot` 0) and in a middle
one (`Psot` past the end). `tests/tile_part_header_past_psot.rs` checks a
header that runs past its `Psot`, on every prefix.

## Signed 32-bit components

| | |
| - | - |
| This decoder | accepts a signed 32-bit component; refuses unsigned 32 bits or more, and 33 to 38 bits, as `Unsupported` |
| OpenJPEG 2.5.0 | refuses every precision over 31 bits when it reads SIZ (`j2k.c:2289` and `j2k.c:6618`) |
| Standard | ISO/IEC 15444-1 allows `Ssiz` up to 38 bits |
| Rule | 1 (looser than OpenJPEG) |
| Tests and fixtures | `tests/signed_32bit.rs` |
| Decided | 2026-11-01 |

A signed 32-bit sample fits the `i32` container exactly. This decoder refuses
what the container cannot hold, as `Unsupported`, from SIZ and before any tile
is read: an unsigned component of 32 bits or more, and any component of 33 to
38 bits (an `Ssiz` past 38 is a malformed `Marker`). A palette column follows
the same rule. No oracle decodes such a file, so `tests/signed_32bit.rs`
derives the expected samples by hand: a signed 8-bit lossless codestream with
only `Ssiz` patched to 32 bits must decode to the same samples. That shows the
depth is accepted and the sign, level shift and clamp are right for small
values; it does not exercise coefficients near 2^31.

## HT placeholder passes

| | |
| - | - |
| This decoder | splits an HT block's first contribution into placeholder passes and the cleanup pass, and skips one bit-plane for every three placeholders |
| OpenJPEG 2.5.0 | gives the first segment one pass, so it reads the length field at the wrong width and loses sync ("segment too long", "Expected EPH marker"), and refuses a block of more than 3 passes |
| Standard | T.814 B.1 to B.3 |
| Rule | 1 |
| Tests and fixtures | `src/tier2/tests/ht.rs`; `tests/conformance_ht.rs` on `ds0_ht_02_b12` and the other multi-layer Part 4 files |
| Decided | not recorded |

An HTJ2K encoder that writes several quality layers can count a block's top
bit-planes as placeholder passes, which carry no bytes (B.1). OpenJPEG's
`opj_t2_read_packet_header` (`t2.c`) and `opj_t1_ht_decode_cblk` (`ht_dec.c`)
do not handle them. This decoder reads them as B.3 says and matches the Part 4
references on those files.

## Region of interest on HT code-blocks

| | |
| - | - |
| This decoder | decodes an `RGN` maxshift on HT code-blocks |
| OpenJPEG 2.5.0 | refuses the block ("We do not support ROI in decoding HT codeblocks", `ht_dec.c`) |
| Standard | T.814 7.6 and Annex H of ISO/IEC 15444-1 |
| Rule | 1 |
| Tests and fixtures | `an_ht_maxshift_block_decodes_by_hand` in `src/tier1/ht/tests.rs`; `tests/conformance_ht.rs` on `ds0_ht_03_b11`, `ds0_ht_03_b14`, `ds0_ht_06_b11`, `ds0_ht_06_b15`, `ds0_ht_06_b18`, `ds0_ht_13_b11`, `ds0_ht_15_b11` and `ds0_ht_15_b14` |
| Decided | #343 |

T.814 7.6 gives an HT block under a maxshift of `s` the `Mb + s` bit-planes of
H-3, and the zero bit-planes count down from there. After the cleanup and
refinement passes, this decoder undoes the shift exactly as it does on an EBCOT
block. So an HT transcode of a Part 1 ROI codestream decodes to the same
samples as its source. The eight Part 4 references above grade within their
compliance class.

The same blocks bring two checks OpenJPEG does not make, since it reads no
field of `CAP`; see [CAP and CPF](#cap-and-cpf). A block with
`Mb + s - P` over 30 (`P` its zero bit-planes) is `Error::Limit`; OpenJPEG
applies the bound to `Mb` on an HT block.

## HT subbands of more than 30 bit-planes

| | |
| - | - |
| This decoder | decodes an HT code-block of a subband with `Mb > 30` when `Mb + s - P` is 30 or less, `P` being its zero bit-planes (`s = 0` without a maxshift) |
| OpenJPEG 2.5.0 | refuses every HT block with `Mb > 30`, whatever its zero bit-planes ("32 bits are not enough ... larger than 30", `ht_dec.c`); its Part 1 path decodes the same case |
| Standard | ISO/IEC 15444-1 A.6.4 and E-2 (`Mb = G + epsilon - 1`, with `epsilon` up to 31 and `G` up to 7, so up to 37 planes); B.10.5 (zero bit-planes); T.814 7.6 |
| Rule | 1 |
| Tests and fixtures | `a_subband_of_more_than_30_planes_decodes_with_a_small_cleanup_shift` in `tests/ht_reject_matrix.rs`; `a_large_maxshift_decodes_with_a_small_cleanup_shift` in `src/tier1/ht/tests.rs` |
| Decided | #417 |

The standard allows a subband of up to 37 magnitude bit-planes and puts no
HT-specific limit below that. OpenJPEG checks `Mb > 30` itself, whatever the
zero bit-planes. The bound here is on the cleanup plane's shift, `Mb + s - P`
less one: this decoder keeps its double-scale values in `i32`, so that shift
must stay under 30. A block whose zero bit-planes keep it there decodes, as in
Part 1, whatever `Mb` is. A block whose shift is over the bound is
`Error::Limit`, and a magnitude that overflows `i32` is refused as malformed.

Measured on hand-built one-block, one-sample HT files (block `00 27 F3 00`):

| `Mb` | zero bit-planes | OpenJPEG 2.5.0 | this decoder |
| - | - | - | - |
| 30 | 28 | 135 | 135 |
| 31 | 29 | refused | 135 |
| 37 | 35 | refused | 135 |
| 31 | 0 | refused | `Error::Limit` |

The test builds the same files in memory.

## Region of interest threshold (Part 1 and HT)

| | |
| - | - |
| This decoder | a coefficient is region of interest when `q >= 2^s`, at double scale `mag >= 2^(s + 1)`, in Part 1 and HT blocks alike |
| OpenJPEG 2.5.0 | region when `mag >= 1 << roishift` at double scale, `q >= 2^(s-1)` (`t1.c`); sets the whole block to 0 when `roishift >= 31` |
| Standard | ISO/IEC 15444-1 Annex H.1 (ITU-T T.800 (08/2002)) |
| Rule | 1 |
| Tests and fixtures | `undo_maxshift_matches_h1_across_the_boundary`, `a_background_coefficient_with_bit_s_minus_one_set_is_kept` and `a_region_coefficient_at_exactly_two_to_the_s_is_unshifted` in `src/tier1/ebcot/passes.rs`; `an_ht_background_coefficient_with_bit_s_minus_one_set_is_kept` and `an_ht_region_coefficient_above_two_to_the_s_is_unshifted` in `src/tier1/ht/tests.rs`; `a_maxshift_of_31_or_more_keeps_the_coefficient` and `an_inexpressible_maxshift_on_a_decodable_block_keeps_it` in `src/tier1/ebcot/passes.rs`; `a_maxshift_of_31_keeps_every_coefficient` in `tests/roi_h1_band.rs` on `tests/fixtures/roi_h1_band/` |
| Decided | #377, #396 |

H.1 sorts each sample of a block under a maxshift of `s` (T.814 7.6 hands HT
blocks to the same step). Step 3 reads: "If Nb(u, v) ≥ Mb and if at least one
of the first Mb ... MSBs (i = 1, ..., Mb) is non-zero, then the value of
Nb(u, v) is updated as Nb(u, v) = Mb." Step 4 reads: "If Nb(u, v) ≥ Mb and if
all first Mb MSBs are equal to zero, then ... discard the first s MSBs and
shift the remaining MSBs s places". The first `Mb` MSBs of a sample, counted
from the top of the `Mb + s` planes, are the bits at or above `2^s`, so "at
least one is non-zero" is `q >= 2^s`. Such a sample is region and is shifted
down `s` planes; anything smaller is background and is not touched. Both coders
do this through one function (`undo_maxshift`). The half-bit reconstruction
offset does not blur it: a background value is at most `2^s - 1`, which
reconstructs to at most `2^(s + 1) - 1` at double scale, and a region value is
at least `2^s`, which reconstructs to at least `2^(s + 1)`.

OpenJPEG's `t1.c` tests `mag >= 1 << roishift` at the same scale, one plane
lower. It takes a background coefficient with bit `s - 1` set (`q` from
`2^(s-1)` to `2^s - 1`) for region, shifts it down `s` planes and gets 0 or a
fraction of its value. The band is real: an encoder that picks the smallest `s`
H.2 allows always puts background values in it. For example, an HT 1x1 block
with `Mb = 5`, `s = 2`, 6 zero bit-planes and the segment `00 27 F3 00` holds
a background `q = 3`. H.1 gives 3; OpenJPEG's rule gives 0.

An 8x8 lossless stream with `SPrgn = 7` and no region
(`tests/fixtures/roi_h1_band/`) shows it on a whole image. Every sample is
background, so H.1 returns the source. `opj_decompress` 2.5.0 returns 128 for
the 32 of 64 samples whose `|sample - 128|` is at least 64, which is every
value in the band. This decoder returns all 64 exactly. The expected output is
the source image, not this decoder's output.

A shift of 31 or more is the same departure. `t1.c` has `if (roishift >= 31)
datap[...] = 0;`, which zeroes the block. By H.1 a sample is region only when
`q >= 2^s`, and no magnitude this decoder holds reaches `2^31`, so every
coefficient is background and is kept. The reading also removes a jump:
`s = 30` kept every coefficient below `2^30` and `s = 31` would have zeroed
the block. `SPrgn` is a free byte, and a block whose zero bit-planes exceed
`Mb` keeps its coded planes in range under any shift, so a crafted stream
reaches it. `roi_band_s31.j2k` is the 8x8 stream above with `SPrgn = 31`:
this decoder returns the source, and `opj_decompress` 2.5.0 returns 128 for
all 64 samples. HT blocks cannot reach it: one with coded passes is refused as a
`Limit` when `Mb + s` is over 30, and one with no passes returns zeros before
`undo_maxshift`. No conformance file or encoder output is known to carry a shift
this large.

None of the conformance or HT ROI codestreams has a coefficient in the band:
the eight HT references, `p0_03`, `p0_06`, `p0_13` and `p0_15` all decode as
they did under OpenJPEG's rule. Only a stream with background coefficients from
`2^(s-1)` up differs. `opj_compress -ROI` cannot make one: it only signals
`SPrgn` and shifts no coefficients (see
[Bypass under a maxshift](#bypass-under-a-maxshift)), so the fixture above is
an encode with the marker and the zero bit-planes added by script.

## MIXED code-blocks

| | |
| - | - |
| This decoder | decodes a tile-component whose code-block style is MIXED (bits `0x40` and `0x80`), telling each block's coder from its first nonzero length field |
| OpenJPEG 2.5.0 | refuses the COD or COC ("Unsupported Mixed HT code-block style found", `opj_j2k_read_SPCod_SPCoc` in `j2k.c`) |
| Standard | T.814 A.4, B.3, and A.3.2 for `Ccap15` bits 15-14 |
| Rule | 1 |
| Tests and fixtures | `src/tier2/tests/ht.rs` (the MIXED section); `a_mixed_style_under_an_htdeclared_cap_is_marker` in `src/codestream/tests.rs`; `tests/conformance_ht.rs` on `ds0_hm_06_b11`, `ds0_hm_06_b18` and `ds0_hm_15_b8` |
| Decided | #344 |

Under MIXED each code-block is an HT block or a Part 1 block (T.814 A.4). The
two read their length fields differently, so tier-2 must know a block's coder
before it reads the block's later fields. A.4 gives the test: an HT block's
first nonzero length field starts with a 0 bit, and `Lblock` is above 3 there.
A field that fails it is a Part 1 block's. A field that passes it is read as
an HT block's, and is a Part 1 block's only if it holds a value no HT block
can have: a cleanup length of 1 or over 65534 (7.1.1), or bytes on
placeholder passes. Until a block
has a nonzero length field, both coders read its fields alike, so the choice
waits for it, in a layer a quality-layer cap drops if need be.

OpenJPEG refuses all three MIXED files at the header, and OpenJPH refuses
MIXED too, so the Part 4 references are the only oracle, and Kakadu made all
three. How another encoder spends its `Lblock` increments on Part 1 blocks
is not tested by any file. All three files are in class. Kakadu's figures
for each against its Part 1 source (`kakadu_stats`) match this decoder's on
all three: `ds0_hm_06_b18` and `ds0_hm_15_b8` decode exactly as `p0_06` and
`p0_15` do, and `ds0_hm_06_b11` has the PAE and MSE Kakadu quotes.

A Part 1 block whose encoder spent a needless `Lblock` increment can pass the
A.4 test, and is then read as an HT block. The A.4 note says a decoder may
try the HT reading and fall back to Part 1 when it fails. Past the length
field, that fallback would need tier-2 to hold both readings of the block. No
file in the corpus needs it: every Part 1 block in the three MIXED files has
`Lblock` 3 or a leading 1 at its first nonzero field. Read as HT, such a block
is expected to fail with the HT decoder's `Codestream` error, which then says
the block was read as HT by the A.4 test: forced through the HT decoder, all 38
Part 1 blocks of the three files fail that way. That is the only evidence that
such a misread fails rather than giving a wrong image. The misread could also
put the rest of the packet header out of step, which has not been seen.

Two more cases follow from settling the coder at the block's first nonzero
length field:

- A block whose length fields are all zero is read as HT, as the A.4 note
  says to try first, and decodes to zeros. Had it been a Part 1 block, an MQ
  decode of its empty segments could give nonzero samples. An encoder has no
  reason to write such a block.
- A first contribution with a valid cleanup length and a refinement length
  over 2046, the most an HT refinement segment holds (T.814 7.1.2), fails as
  HT with `Error::Codestream`. It is not read again as a Part 1 block, since
  the cleanup length already passed the A.4 test, and telling the two apart
  would need tier-2 to go back over the packet header.

A Part 1 block of a MIXED tile-component is one codeword segment of any number
of passes, since A.4 allows it neither bypass nor termination on each pass.
OpenJPEG splits a Part 1 block's passes at 109 into a second segment, with a
length field of its own; it does not decode MIXED. A packet header may signal
more than 109 passes even on a block of few bit-planes, so the split can change
how the rest of a header is read, but not which of the block's bytes are
decoded: tier-1 decodes at most 88 passes (30 bit-planes), all in the first
109.

## Set stuffing bits in the HT VLC and MagRef streams

| | |
| - | - |
| This decoder | skips the stuffing bit, set or not |
| OpenJPEG 2.5.0 | ORs a set stuffing bit into the lowest bit of the next byte, so the bits after it change |
| Standard | T.814 7.1.4 (`initVLC`, `importVLCBit`) and 7.1.6 (`importMagRefBit`) |
| Rule | 1 |
| Tests and fixtures | `vlc_skips_a_set_stuffing_bit`, `a_set_vlc_stuffing_bit_does_not_change_the_block` and `magref_reads_backward_lsb_first_unstuffs_and_zero_fills` in `src/tier1/ht/tests.rs`; `tests/ht_vlc_stuffing.rs` with the block pairs in `tests/fixtures/ht_vlc_stuffing/` |
| Decided | 2026-11-15, follow T.814 (skip the bit) |

The HT VLC and MagRef streams are read backward. A byte whose seven low bits
are all ones, after a byte above 0x8F, carries a stuffing bit in its top bit.
The first MagRef byte read (the segment's last) counts as following such a
byte. The VLC stream's first nibble (the top half of byte `Lcup - 2`) carries
one when its three low bits are ones. The packers of the informative F.4
(`emitVLCBits`, `emitMRBit`) write it as 0. T.814 tells the decoder to skip it:
`importVLCBit` and `importMagRefBit` take 7 bits from such a byte, and
`initVLC` takes 3 from such a nibble. The 7.1.6 note says "the MSB of the last
byte in the HT MagRef byte-stream will be skipped if its seven LSBs are all
1". Neither procedure calls `error()`, unlike `importSigPropBit` and
`importMagSgnBit`: the standard expects a set bit may arrive and says to skip
it.

OpenJPEG's `rev_init`, `rev_read` and `rev_read_mrp` (`ht_dec.c`) shift the
next byte in one place lower but keep the whole byte, so a set stuffing bit
lands on the next byte's lowest bit. When that bit is 0, the two decoders read
different values and neither warns. The F.4 packers never set the bit, so
streams they write decode the same in both.

Measured with `opj_decompress` 2.5.0 on single-block codestreams:

- MagRef: a 2x33 block (style 0x48, 12-bit) whose refinement segment ends in
  `0xFF`. OpenJPEG gives 2045 at sample 30 on the reversible path and 1936 on
  the irreversible one, where this decoder gives 2046 and 1968. With the last
  byte `0x7F`, which T.814 reads the same way, OpenJPEG matches this decoder.
- VLC: a 2x8 block in a subband of 6 planes with 2 zero, 12-bit, and the
  cleanup segment `7F 47 93 F7 5C F6 00`, whose first VLC nibble is 0xF.
  OpenJPEG differs from this decoder on 12 of 16 samples. With the nibble 0x7
  (`... 5C 76 00`), OpenJPEG matches this decoder, which decodes both the
  same. Of 150 random cleanup-only blocks with the nibble 0xF, 10 decode
  differently in OpenJPEG from their 0x7 twin, while this decoder decodes
  each pair the same.

On blocks this decoder reads, it is the only cleanup-pass difference a
random differential found (#368). Of 41,936 crafted cleanup-only blocks,
OpenJPEG gave other samples on 165 and would not decode 121 that this decoder
reads. Every one had a set VLC stuffing bit. With the bits cleared, the two
decoders gave the same samples on every block both decode. Each block whose
samples differed decoded here the same as its cleared twin. A VLC reader that
ORs the bit in, as OpenJPEG does, gives OpenJPEG's samples on the 11 such
pairs in `tests/fixtures/ht_vlc_stuffing/`, and refuses the 3 that OpenJPEG
refuses as malformed. A cleared twin reads the same as its block under T.814
unless the stuffing bytes chain, as after a 0xFF stuffing byte
(`12 34 7F FF A0 25 00`) or a stuffing first nibble (`12 34 56 7F F4 00`):
clearing the first bit changes `VLC_last`, so the next byte is no longer a
stuffing byte. The fixture generator refuses such blocks.

OpenJPH (master 97a9579) reads the bit the same way as OpenJPEG. This
decoder follows T.814's text: `importVLCBit` overwrites `VLC_tmp` with the
next byte, and the F.4 packer writes the bit as 0.

OpenJPEG 2.5.0 can also abort the process on such a block. `mel_init`
(`ht_dec.c:319`) reads ahead up to the first four MEL bytes and asserts when
a 0xFF is followed by a byte above 0x8F. In a build with assertions enabled,
such as the Debian/Ubuntu package, it aborts. A Release build still ORs the
VLC and MEL stuffing bits in (`mel_init`, `ht_dec.c:328`), so it decodes such
blocks differently in general; on the two fixtures below it decodes as this
decoder does. T.814 7.1.3 (`importMELBit`) skips the MEL stuffing bit with no
error, and this decoder decodes the block. In every case seen (33 of the
24,000 random-byte blocks), that 0xFF also carries a set VLC stuffing bit. Two
are fixtures, both 5/3:

- A 4x16 12-bit block, 13 bit-planes with 7 zero, and the segment
  `C6 A5 D9 FF C0 1F 65 78 00`.
- A 2x17 8-bit block, 4 bit-planes with 2 zero, and the segment
  `15 11 0F 85 7E 0F 95 F6 FF AC 2D 67 00`.

Their test pins only that the block decodes, without an abort, as its cleared
twin does. It cannot tell skipping the bit from ORing it: the MEL decode stops
before the 0xFF, and the VLC either never reads past it (2x17) or reads next a
byte whose low bit is already 1 (0xD9 on 4x16).

Refusing such a stream, as for a set SigProp or MagSgn stuffing bit, would go
past the standard, which defines a decode here. Following OpenJPEG would read
bits that T.814 says to drop.

## The `NLT` marker

| | |
| - | - |
| This decoder | refuses a codestream with an `NLT` marker (ISO/IEC 15444-2) as `Unsupported` |
| OpenJPEG 2.5.0 | skips the marker as an unknown one and decodes |
| Standard | ISO/IEC 15444-2 defines `NLT` as a non-linearity applied to the samples; Part 1 has no such marker |
| Rule | 3 (an error over a wrong image) |
| Tests and fixtures | the `NLT` row of `reject_matrix_maps_every_out_of_subset_input_to_its_typed_error` (`src/codestream/tests.rs`) |
| Decided | #78 (Part 2 markers refused); entry added in #435 |

`NLT` changes the decoded values, so a decoder that skips it returns samples
that are not the image the encoder meant, with no error. OpenJPEG does that:
a Part 1 codestream with an `NLT` segment added to the main header decodes to
the same bytes as without it. This decoder
refuses the file, as it does every Part 2 marker (`DCO`, `VMS`, `DFS`, `ADS`,
`MCT`, `MCC`, `MCO`, `CBD`, `ATK`; 0xFF70 to 0xFF79), in either header. The
message names the marker. OpenJPEG defines only `MCT`, `MCC`, `MCO` and `CBD`
in `j2k.h`. It reads those four (`j2k.c:1426-1431`), and skips the other six
(`DCO`, `VMS`, `DFS`, `ADS`, `NLT`, `ATK`) with "[WARNING] Unknown marker"
([below](#an-unknown-marker-in-the-main-header)).

## An unknown marker in the main header

| | |
| - | - |
| This decoder | refuses a marker it does not know in the main header as `Unsupported` |
| OpenJPEG 2.5.0 | warns "Unknown marker", skips the segment and decodes |
| Standard | A marker code belongs to some part of the standard; Part 1 does not say how to read one a decoder does not know |
| Rule | 3 (an error over a wrong image) |
| Tests and fixtures | `an_unknown_marker_in_the_main_header_is_unsupported` (`tests/openjpeg_departures_579.rs`); `unknown_marker_segments_are_walked_then_reported_unsupported` and the reject matrix (`src/codestream/tests.rs`); `tests/main_header_fault_order.rs` |
| Decided | the refusal began in #84 (5ed9748); no decision recorded; entry added in #579 |

A marker this decoder does not know may change what the packet data means, as
`NLT` does, and the walk cannot tell. So it refuses, where OpenJPEG skips it
by its length. Reserved segment-less markers
(0xFF30 to 0xFF3F) are skipped in the main header, as A.1.3 says.

Two codes that OpenJPEG also skips as unknown are refused here as
`Codestream`, for where they are rather than for what they are:

- `EPH` in the main header: "`EPH` (0xFF92) is not permitted in the main
  header". Table A.2 puts it in the packet data, and it is refused there as
  `PPT` and `SOP` are (`packet_markers_in_the_main_header_are_codestream`).
- A reserved 0xFF30 to 0xFF3F code before `SIZ`: "`SIZ` must be the first
  marker after `SOC`", as A.6 requires
  (`a_reserved_marker_before_siz_is_codestream`).

`opj_decompress` 2.5.0 warns "Unknown marker" for each and decodes, with and
without `-allow-partial`. Repro: in the `jp2c` box of
`tests/fixtures/jp2_real/byte_tlm_plt.jp2` (length 0), add `FF92` before
the `COD`, or `FF30` between `SOC` and `SIZ`. It writes an image
byte-identical to the one it writes for the unedited file. (A raw `.j2k`
with `FF30` after `SOC` is not read at all: `opj_decompress` takes its
format from the first four bytes, `FF4F FF51`.)

The refusal waits for the main header to reach its first `SOT`. If the walk
stops on a structural fault first (a length below 2, a byte that is not a
marker, `SOC`, `SOD` or `EOC`, or more than 65536 marker segments), the
code was most likely damage, such as a damaged first `SOT`, and that fault is
reported as `Codestream` or `Marker` (`tests/main_header_fault_order.rs`).
OpenJPEG skips the code there too, and reports the first fault after it (a bad
segment or a structural fault) or decodes on.

Repro: add `FF7F 0002` (an unassigned code, length 2, no body) before the
`COD` of `tests/fixtures/multicomponent_lossless.j2k`. `opj_decompress`
(2.5.0) prints

```text
[INFO] Start to read j2k main header (0).
[WARNING] Unknown marker
[INFO] Main header has been correctly decoded.
```

and writes an image byte-identical to the one it writes for the unedited file.
This decoder returns `Unsupported`: "unrecognized marker 0xFF7F in the main
header".

This decoder does not judge the marker segments after the unread marker.
They may use values that the marker's part defines, so Part 1 rules could
refuse a valid Part 2 file with the wrong error. A segment there that Part 1
refuses, such as a `COD` with 33 decomposition levels, loses to a later
structural fault, or to the `Unsupported` refusal where the header reaches
`SOT`. After an unknown marker OpenJPEG judges it: it warns "Unknown marker",
then fails with "Invalid value for numresolutions : 34, max value is set in
openjpeg.h at 33" and "Error reading COD marker". The file is refused either
way; only the error differs (`tests/main_header_fault_order.rs`). OpenJPEG reads
`MCT` itself, so after one it reports that marker's own error first, if its body
is bad.

The Part 2 markers OpenJPEG does not define (`DCO`, `VMS`, `DFS`, `ADS`,
`NLT`, `ATK`; codes in ITU-T T.801, Table A.19) get the same outcome from
OpenJPEG, and `Unsupported` here, with the marker named ([The `NLT`
marker](#the-nlt-marker)).

## A tile size that overflows OpenJPEG's tile count

| | |
| - | - |
| This decoder | decodes the tile grid the SIZ gives |
| OpenJPEG 2.5.0 | refuses ("Invalid number of tiles : 1 x 4294967233 (maximum fixed by jpeg2000 norm is 65535 tiles)", for a 65-row image; the number depends on the image height) |
| Standard | Eq. B-5 gives the tile count as ceil((Ysiz - YTOsiz) / YTsiz), which is 1 when `YTsiz` exceeds the image |
| Rule | 1 |
| Tests and fixtures | none committed; measured on a small fixture with `YTsiz` set to `0xFFFFFFFF` |
| Decided | not recorded |

`opj_j2k_read_siz` computes the tile count with `opj_int_ceildiv` on values it
casts to `OPJ_INT32` (`j2k.c:2336`). A `YTsiz` of `0xFFFFFFFF` is -1 as a signed
int, so the quotient is negative, wraps to a huge unsigned count, and the file
fails the 65535-tile check. This decoder does the sum in wider integers and
finds one tile. The output is byte-identical to OpenJPEG's decode of the same
file with `YTsiz` patched to the image height.

## A tile with no sample of a component

| | |
| - | - |
| This decoder | decodes the file: the tile-component has no precinct, no packet and no sample |
| OpenJPEG 2.5.0 | decodes some such files to the same image; fails others ("failed to decode image"). On random small subsampled grids it failed 153 of 184 whole decodes (2.5.0) |
| Standard | Eq. B-12 gives `tcx0 == tcx1` or `tcy0 == tcy1`; B-15 and B.6 give such a tile-component no precinct, so no packet |
| Rule | 1 |
| Tests and fixtures | `tests/empty_tile_component.rs`, `tests/main_header_fault_order.rs`; `tests/fixtures/empty_tile_component/opjfail_l1_lrcp.j2k`, `probe_none_l1.j2k`, `no_tile_part_l1.j2k` |
| Decided | #595, 2026-11-21; #817 (no tile-part) |

A tile narrower than a component's `XRsiz` or shorter than its `YRsiz` can
hold no sample of it, and SIZ allows that. Where OpenJPEG decodes such a
file, its image is this decoder's, bit for bit (the files are lossless,
5/3). It fails two kinds:

- With a wavelet level or more, a tile with no sample of a component after
  a tile that has some. The earlier tile allocated the component's output,
  and `opj_j2k_update_image_data` (`j2k.c`) then copies the empty
  tile-component at `resno_decoded` 0. That resolution starts before the
  output's origin, so the width it works out is negative, and the copy
  returns false. `opjfail_l1_lrcp` is an `opj_compress` encode of this
  kind. Each of its tiles, with the components it holds a sample of,
  decodes under `opj_decompress -t <N> -c <those>` to this decoder's tile,
  and the whole image is those tiles put in place.
- A tile that holds no sample of any of its components, at any number of
  wavelet levels ("Failed to decode tile N/M"). This is a separate path
  from `opj_j2k_update_image_data`. `probe_none_l1` is one: one component,
  `XRsiz` 2, one level, and tile 1 holds no sample. Its tile 0 decodes
  under `opj_decompress -t 0` to this decoder's image.

A tile that holds no sample of any component has no packet, so an encoder
has nothing to write for it, and it needs no tile-part. Such a tile with no
tile-part is not missing: a decode with `strict` on accepts it, and with
`strict` off the report does not name it (#817). It may carry a tile-part
too, as `probe_none_l1`'s tile 1 does. OpenJPEG never decodes such a tile
when it has no tile-part, so it decodes these files whole:
`no_tile_part_l1`, whose 18 edge tiles hold no sample and carry no
tile-part, decodes to this decoder's image. The test is at full resolution:
a tile that holds a sample only before a reduction still has packets, and
without a tile-part is missing at any reduction.

A component with no sample in the whole image is refused with `SIZ`
(`Error::Marker`), as OpenJPEG fails to decode it. OpenJPEG finds this only
once it decodes, so where a structural fault follows `SIZ` in the main header
(a length below 2, a byte that is not a marker) OpenJPEG reports that fault,
while this decoder reports the `SIZ`, as it does for every prefix that holds
the `SIZ` (`tests/main_header_fault_order.rs`).

A resolution reduction that leaves a component with no sample in the
image is an older, separate case: this decoder returns the component 0
wide or 0 high, where OpenJPEG fails ("Failed to decode all used
components").

## A reduction checked against the merged levels

A `COD` sets the levels of every component, and a `COC` overrides them for one
(A.6.1, A.6.2). The levels are per component, so the reduction is checked
per component: the file is accepted when every component, after the `COD` and
`COC`s are merged, has at least as many levels as the reduction.

| Decoder | A `COD` of 1 level, a `COC` on every component raising it to 5, at a reduction of 3 |
| ------- | ----------------------------------------------------------------------------------- |
| OpenJPEG 2.5.0 | `opj_decompress -r 3` refuses at the `COD`, as it reads it, before the `COC`s: "Error decoding component 0. The number of resolutions to remove (3) is greater or equal than the number of resolutions of this component (2) Modify the cp_reduce parameter.", "Error reading COD marker", "failed to read the header" (exit 1) |
| This decoder | checks the reduction against each component's final level count, so it decodes |

Without `-r`, `opj_decompress` decodes the same file to the image of the
original with its `COD` at 5 levels. Here the reduced image equals
`opj_decompress -r 3` on that original, whose `COD` itself has 5 levels
(`tests/coc_levels_reduction.rs` on `tests/fixtures/coc_levels/`, through
`read_header_with`, `decode_with` and `IncrementalDecoder`). With no `COC`s the
same edit is refused here too, so the check is still made. The order of that
check among the other header checks is in
[The order of the header checks](#the-order-of-the-header-checks).

## A `PPM` whose `Nppm`s are all 0

| | |
| - | - |
| This decoder | reads the `PPM`: each tile-part has no packet header, and none is read from the tile-part data. A strict decode then refuses the tile ("the packed packet headers of tile 0 end before the last packet"); with `strict` off the image comes back with the packets reported missing |
| OpenJPEG 2.5.0 | refuses ("Not enough memory to read PPM marker") |
| Standard | Table A.38 gives `Nppm` the range 0 to 2^32 - 1; A.7.4: with a `PPM` present, "all the packet headers shall be found in the main header", and "packets distributed in the bit stream of the tile-parts are disallowed" |
| Rule | 1 |
| Tests and fixtures | `tests/ppm_nppm.rs`, built from the main headers of `tests/fixtures/packed_overrun/ppm_whole.j2k` and `ppm_two_parts.j2k` |
| Decided | #596, 2026-11-26 |

OpenJPEG's refusal is incidental, not a rule it applies. `opj_j2k_merge_ppm`
adds up the `Nppm`s and allocates a buffer of that many bytes
(`j2k.c:3985`). When they add up to 0, `opj_malloc(0)` returns NULL, which
it reports as running out of memory (`j2k.c:3987`). An `Nppm` of 0 beside
one that is not 0 decodes in both decoders, where the `Nppm` of 0 is a
tile-part that holds no packet (`an_nppm_of_0_beside_one_that_is_not_decodes`).

This decoder reads the `PPM` as written. A tile-part whose `Nppm` is 0 has no
packet header, and its packet headers are still taken as packed: the data
after its `SOD` is never read for packet headers, as A.7.4 rules out. So
the all-zero files in `tests/ppm_nppm.rs` give, with `strict` on, "the packed
packet headers of tile 0 end before the last packet", and with `strict` off the
sample 128 (every coefficient 0) and a report that is not complete. That
includes a file whose tile data holds the packet header OpenJPEG decodes to 176
when it is packed. No valid codestream has every `Nppm` 0: it has at least one
packet, and a packet header takes at least a byte.

## Where a `PPM` segment may end

A `PPM` segment that ends inside a 4-byte `Nppm` field, so that the field
continues in the next segment, is refused by both decoders. A.7.4 reads: "Every
marker segment in this series shall end with a completed packet header. However,
the series of Ippm parameters described by the Nppm does not have to be complete
in a given marker segment. Therefore, it is possible that the next PPM marker
segment will not have a Nppm parameter after Zppm, but the continuation of the
Ippm series from the last PPM marker segment." (ITU-T T.800 (08/2002); T.800
(11/2015) says the same, with "an Nppm".) A continuation carries `Ippm` bytes,
not the rest of an `Nppm`, so this decoder refuses the split field as
`Error::Marker`, and OpenJPEG gives "Not enough bytes to read Nppm"
(`j2k.c:3958`).

Two other shapes break "Every marker segment in this series shall end with a
completed packet header" (A.7.4), and both decoders read them. They are not
departures:

- a `PPM` segment ends right after a whole `Nppm`, before that packet header
  starts;
- a `PPM` segment ends partway through a packet header.

No bytes are lost, so the image is complete. Both decoders decode each to
the same image as the file whose segments end on a completed packet header;
this one does so with `strict` on as well (opj_decompress 2.5.0 gives 176 for
each test file, as for the conforming one). This is error correction that
costs nothing, so this decoder does not refuse it
(`ppm_segments_ending_before_or_inside_a_packet_header_decode` in
`tests/ppm_nppm.rs`).

## The JP2 box layer

The JP2 box layer follows OpenJPEG 2.5.0 where a file bends Annex I in a way it
tolerates, and differs from it in both directions in the entries below. It
follows OpenJPEG on:

- `ihdr` anywhere in `jp2h`, a second `jp2h` merged into the first, and a
  header box misplaced at the top level after `jp2h`, applied as if it were
  inside;
- a `jp2c` box whose length is wrong ([A `jp2c` whose length is
  wrong](#a-jp2c-whose-length-is-wrong));
- an `ihdr.NC` that differs from `Csiz`, which decodes, as there: the
  codestream decides the image, `bpcc` is still held to `NC`, and the
  palette's `cmap` is checked against `Csiz`, as OpenJPEG checks it
  (2026-11-01);
- an `ihdr` with a zero width, height or `NC`, or an `NC` over 16384, refused
  as OpenJPEG refuses it;
- the `res ` box, which OpenJPEG never reads, never failing a decode: a
  malformed `resc` or `resd` is reported as absent;
- a malformed header box after the codestream (a second signature or `ftyp`
  box, a `jp2h` without `ihdr`, a `colr` running past the end of the file, a
  bad `cdef`), which is `FileFormat`, as in OpenJPEG, which runs its box
  handlers on what follows `jp2c` once it has decoded (`src/jp2/after.rs`).

### The order of the header checks

The header is checked before any tile data is read, in this order
(`read_jp2_prefix` in `src/pipeline/header.rs`):

1. The box walk, then the layout of the `pclr`, `cmap` and `cdef` boxes: how
   many there are, their order and their payloads. OpenJPEG refuses these as
   it reads `jp2h`, before the codestream (`opj_jp2_read_pclr`,
   `opj_jp2_read_cmap`, `opj_jp2_read_cdef`).
2. The codestream's main header, then the sample limit on the area the
   selection reads.
3. `ihdr` against SIZ, then the resolution reduction.
4. The selection: the region and the components. OpenJPEG refuses it when
   the decoded area is set.
5. What the `pclr`, `cmap` and `cdef` boxes say about the components, then
   the header boxes after the codestream, then the metadata. OpenJPEG checks
   these only after it has decoded the tiles (`opj_jp2_check_color`, and its
   box handlers on what follows `jp2c`).
6. The sRGB step.

Steps 2 to 4 are in the order a raw codestream is checked, so a codestream
and its JP2 wrapper give the same error for the same options, except under
`ColorOutput::Srgb`. A raw codestream declares no color space, so it refuses
sRGB output of three or more components before the reduction and the
selection. A JP2 file plans the step last, from its color space and its
channels. OpenJPEG has no sRGB refusal.

The tile caps (the precincts and code-blocks a tile may have) come after
these steps. On a JP2 file, `read_header` counts them after the sRGB step
(`check_geometry`), and the decode counts each tile as it reads it, after that
step too. On a raw codestream, they come right after the selection.

When an input has more than one fault, which one is reported can change in
any release. What holds is that when `read_header_with` returns an error,
`decode_with` returns the same one, and a codestream and its JP2 wrapper
report the same one. The exceptions are:

- sRGB output, whose step comes in a different place on the two paths
  (above).
- The sample limit and the tile caps, which count a JP2 file's own bytes
  (`resource-bounds.md`). Past 64 MiB the wrapper can admit what the bare
  codestream refuses, or refuse it with a different message: a different
  sample count, or a smaller factor to retry with.
- A `Limit` or `InvalidOptions` the header read gives for a tile, where the
  decode first refuses the file for something only it checks: a fault or a
  work bound in a lower tile's data, or, with `strict` off, the work charged
  for tiles that hold a sample and have no tile-part.

Separately, `read_header_with` can return `Ok` for a fault only decoding
finds. A JP2 file's box faults have no
codestream counterpart.

This order is what lets `read_header` return the same error as `decode` for
every header fault. It differs from OpenJPEG's in these places, all between
two faults that both refuse the file. Each is an order the decoder already
had, not a new choice:

- **A main-header fault and an `ihdr` that disagrees with SIZ.** OpenJPEG
  compares them as it reads SIZ, before the rest of the main header, so a
  file with both reports the `ihdr` fault ("Error with SIZ marker: IHDR w(1)
  h(1) vs. SIZ w(64) h(64)" with a `COD` of 2^11 x 2^11 code-blocks). Here
  the whole main header is read first, so that file reports the `COD`'s
  `Marker`. The decoder already had this order.
- **A reduction and a later main-header fault.** OpenJPEG refuses the
  reduction as it reads each `COD` or `COC`, so a fault in a marker segment
  after that one is not reached. Here the reduction is checked once the main
  header is read, so the later segment's fault comes first. The decoder
  already had this order.
- **A layout fault and a fault in a later `jp2h` box such as `colr`.**
  OpenJPEG reports the first in file order. Here `colr` is checked in the box
  walk of step 1, before the layout, so a `cdef` of 0 channels followed by a
  `colr` of 2 bytes reports the `colr` fault here and "Number of channel
  description is equal to zero in CDEF box." there. Between the `pclr`,
  `cmap` and `cdef` boxes, the first fault in file order wins, as in
  OpenJPEG. The decoder already checked `colr` first.
- **A sample limit refusal.** OpenJPEG has no sample limit (see
  [resource-bounds.md](resource-bounds.md)), so the refusal here can come
  before an `ihdr` or reduction fault that OpenJPEG reports. The decoder
  already had this order.
- **A fault in step 5 and a tile fault.** Step 5 runs before the tiles, where
  OpenJPEG checks it after decoding them, so a file with a palette or `cdef`
  fault and a tile fault reports the box fault here and the tile fault
  there. The decoder already had this order.

### `ftyp` without `jp2 ` or `jph `

| | |
| - | - |
| This decoder | refuses as `Unsupported` |
| OpenJPEG 2.5.0 | decodes the first codestream |
| Standard | a file without `jp2 ` compatibility says a JP2 reader cannot present it correctly; `jph ` says the same for a JPH reader (ISO/IEC 15444-15 D.3) |
| Rule | 3 (an error over a possibly wrong image) |
| Tests and fixtures | `a_jpx_jpm_or_mj2_without_jp2_or_jph_compatibility_is_unsupported` and `jph_compatibility_in_brand_or_list_is_enough` (`src/jp2/tests.rs`); the "no jp2 in brand or compatibility list", JPM, MJ2 and `jph ` rows of `every_robustness_table_row_has_its_outcome` (`src/jp2/tests/matrix.rs`) |
| Decided | 2026-11-01; `jph ` accepted 2026-11-15 (#345) |

A file whose `ftyp` claims neither `jp2 ` nor `jph ` compatibility (pure JPX,
JPM or MJ2) says a JP2 reader cannot present it correctly (composited
codestreams, Part 2 extensions, `rreq` features), so its first codestream can
be the wrong image with no error. Refusing it lets a later JPX reader produce
the right image without silently changing output that already "worked".

### `Psot = 0` at the end of `jp2c`

| | |
| - | - |
| This decoder | ends a `Psot = 0` last tile-part at the end of its `jp2c` box when the packet walk ends exactly there; otherwise reads to the end of the file and refuses bytes left after the last packet |
| OpenJPEG 2.5.0 | always reads to the end of the file and ignores bytes left after the last packet |
| Standard | the `jp2c` box holds the codestream |
| Rule | 1 at the box end; 3 for the leftover bytes |
| Tests and fixtures | `tests/psot_zero.rs`, `tests/fixtures/psot0/` (`jp2_t2bomb_*`, `jp2_t2_sweep_*`) |
| Decided | #183, 2026-11-10 |

A `Psot = 0` last tile-part ends at the end of its `jp2c` box only when the
packet walk ends exactly there. Otherwise it runs to the end of the file. The
box end is used when all of these hold:

- the box declares a length (with or without an `EOC`);
- that length ends at least two bytes before the end of the file;
- the box holds every tile-part's `SOT`;
- tier-2 walks the packets of that tile-part's tile to exactly the box's end.

Tier-2 refuses bytes left after the last packet and a tile-part that ends
before its last packet, so the last condition holds only when the packets end
there. OpenJPEG, which reads the tile-part on to the end of the file, then
reads the same packets when the tile has 999 layers or fewer ([More than 999
layers](#more-than-999-layers)). Read to the end of the file, those packets are
followed by bytes left after them, which are refused, so a fault in tier-1 is
the same fault either way.

When the box end is not used (`LBox` 0, or a length that ends inside the
codestream with more bytes after the codestream), the tile-part runs to the
end of the file in both decoders, so the bytes after its last packet are tile
data. OpenJPEG ignores them; the codestream parser rejects them with a
`Codestream` error that counts the bytes left after the last packet, as it
does for a raw codestream.
The packets themselves decode, so this is not the
[leftover-bytes rule](#bytes-left-after-the-last-packet) of a raw stream.

The check is part of reading the file's structure, so `read_header` makes it
too: it walks that one tile's packet headers, without decoding any samples.
Every step of the walk is bounded, since a one-byte packet header can step over
each row of code-blocks of its precinct and a positional progression order can
sweep millions of positions that hold no packet. A codestream of more than 4096
tiles or 1024 components, or of fewer than 14 bytes per tile, is not walked,
nor is a tile of more than 2^14 code-blocks or precincts, and the walk stops
after max(2^22, 8 × the tile's data bytes) steps, counted as the decode's bound
counts them ([The tier-2 work bound](resource-bounds.md#the-tier-2-work-bound)).
Past a bound the check answers no, and the codestream is read to the end of the
file as above (`jp2_t2bomb_*` and `jp2_t2_sweep_*` in `tests/fixtures/psot0/`).

When the box's end is used, the boxes after it are walked by the rules for the
boxes after the codestream and reported as metadata (`xml `, `uuid` and the
like); otherwise the bytes after the box are tile data and nothing is reported
from them. Neither decoder reads header boxes there: OpenJPEG's walk after the
decode starts at the end of the file.

### A `jp2c` whose length is wrong

A `jp2c` whose length is wrong (past the end of the file, `LBox` 2..7, `XLBox`
below 16, shorter than its header, or shorter than its codestream) decodes as
in OpenJPEG, which ignores the length: the codestream is read from the box to
its last tile-part. The boxes after the codestream are walked from where
OpenJPEG's decoder stops, and their header boxes are read again, as OpenJPEG
does once it has decoded, failing where OpenJPEG fails. So a malformed header
box there, or padding inside the `jp2c` box that reads as one, is `FileFormat`
in both.

### Palette

| | |
| - | - |
| This decoder | follows OpenJPEG on what it accepts and on its output samples; refuses a column too deep for `i32`; keeps each channel's own sub-sampling |
| OpenJPEG 2.5.0 | decodes deep columns; sizes every channel by the first one's grid |
| Standard | Annex I (`pclr`, `cmap`) |
| Rule | 3 for deep columns; 1 for mixed sub-sampling (OpenJPEG crashes) |
| Tests and fixtures | `jp2_palette_subsampled_*`; `src/jp2/tests/palette.rs` |
| Decided | 2026-11-01 |

The palette (`pclr` + `cmap`) follows OpenJPEG on what it accepts and on its
output samples, including its quirks: `cmap` holds `NPC` entries whatever its
length, a palette channel `i` must read column `i` (another column is
`Unsupported`, as OpenJPEG refuses it), a direct channel `i` takes column `i`'s
depth, signed entries are not sign-extended, and a single-component file whose
`cmap` leaves a column unused is read as the identity mapping. Two differences:

- Stricter: a palette column too deep for the `i32` sample container (unsigned
  32 bits, or more than 32) is `Unsupported` when the palette is applied, as
  such a codestream component is. OpenJPEG decodes it.
- Looser: palette and direct channels from components of different
  sub-sampling each keep their own component's grid. OpenJPEG sizes every
  channel by the first one's grid and crashes or leaves samples unset, so
  `jp2_palette_subsampled_*` are graded by table lookup over OpenJPEG's
  decode of the bare codestream.

### Channel definitions

| | |
| - | - |
| This decoder | labels each channel with the `cdef` entry that names it, so the label moves with the samples |
| OpenJPEG 2.5.0 | keeps only the type, in `comps[].alpha`, at the position named before the swap, and never writes it out |
| Standard | I.5.3.6 |
| Rule | 1 |
| Tests and fixtures | `every_channel_is_labeled_with_its_entry` in `src/jp2/tests/channels.rs`; the `jp2_cdef_*` fixtures |
| Decided | not recorded |

Channel definitions (`cdef`) follow OpenJPEG on what it accepts and on the
output channel order, including its sequential swap rule: each color entry
swaps its channel to `Asoc - 1`, later entries follow their channels, and an
entry may repeat a channel once every channel is named. The labels on
`Jp2Metadata::channels` have no OpenJPEG output to match: its library keeps
only the type, in `comps[].alpha`, which `opj_decompress` never writes out
(no PGX, PNG or TIFF writer reads it). That field is also written to the
position the entry named before its swap, so after a swap it can sit on the
wrong channel (an ARGB layout loses its opacity flag). Here each channel
carries the entry that names it, so the label moves with the samples, as
I.5.3.6 defines `Cn`.

### Default labels without `cdef`

| | |
| - | - |
| This decoder | the first N channels are colors 1 to N, N being the color space's number of colors; each channel past N is unspecified |
| OpenJPEG 2.5.0 | labels nothing (every `comps[].alpha` is 0); `opj_decompress` decides by component count |
| Standard | I.5.3.6 gives a channel past N no meaning |
| Rule | 1 |
| Tests and fixtures | `a_gray_profile_on_two_channels_without_cdef_is_gray_plus_opacity`, `an_srgb_file_with_a_differently_formatted_fourth_channel_passes_through` |
| Decided | not recorded |

Without a `cdef`, libopenjp2 labels nothing, so the default labels have no
oracle either. `opj_decompress` decides by component count, not by a label:
its writers (`convertpng.c`, `convert.c`) and `color.c` take the last component
of two or four as alpha (PNG caps at four; PGX and raw output have no alpha),
and read two components as gray plus alpha. This decides two
`ColorOutput::Srgb` cases, both in [srgb-output.md](srgb-output.md): two
components with a grayscale ICC profile and no `cdef` convert as gray plus
opacity ([row 20](srgb-output.md#rows-20-and-24-profiles-that-convert)), and
an enumerated sRGB file of four components and no `cdef`, whose fourth differs
in format from the colors, passes through as coded ([row
6](srgb-output.md#rows-6-and-7-srgb-and-grayscale)).

### Application-defined channels (`cdef` `Typ` 3)

| | |
| - | - |
| This decoder | in a JPH file, decodes; the channel is `ChannelType::ApplicationDefined` with its `Asoc` as stored, and moves nothing. In any other file, refuses as OpenJPEG does |
| OpenJPEG 2.5.0 | refuses when the `Asoc` is past the last channel ("Invalid component index") |
| Standard | ISO/IEC 15444-15 D.6.3: `Typ` 3 is an application-defined channel, and its `Asoc` means what the application says |
| Rule | 1 |
| Tests and fixtures | `file10_reports_application_defined_channels_and_no_color_space` (`tests/conformance_ht.rs`, on `file10_b11.jph` and `file10_b12.jph`); the two "cdef Typ 3 with Asoc past the last channel" rows (in a JPH file, in a JP2 file) of `every_robustness_table_row_has_its_outcome` (`src/jp2/tests/matrix.rs`); `a_jph_file_labels_application_defined_channels` and `typ_3_outside_a_jph_file_is_reserved` (`src/jp2/tests/channels.rs`) |
| Decided | 2026-11-14 (#345); limited to JPH files 2026-11-15 |

OpenJPEG holds every `Asoc` other than 0 and 65535 to the channel count
(`opj_jp2_check_color`), whatever the type, so it refuses both `file10` files
of the ISO/IEC 15444-4 JPH set: four of their five channels are `Typ` 3 with
`Asoc` values from 17004 to 21100. Their references are the five planes as
coded, and this decoder matches them bit for bit (`file10_b12`) and within
Kakadu's recorded error (`file10_b11`). The `Asoc` of any other type is still
checked as OpenJPEG checks it, and only a color channel (`Typ` 0) is moved by
its `Asoc`.

A file is a JPH file when `jph ` is its brand or in its compatibility list. In
any other file `Typ` 3 is reserved (I.5.3.6), and it is read as OpenJPEG reads
it: the channel is `ChannelType::Other(3)`, its `Asoc` names a color, and an
`Asoc` past the last channel is refused. So this departure applies to JPH
files only.

## The `jp2i` and `uinf` boxes

| | |
| - | - |
| This decoder | returns `jp2i` contents as bytes; reports a `uinf` only when it is well formed |
| OpenJPEG 2.5.0 | skips both box types |
| Standard | ISO/IEC 15444-1 I.6, I.7.3, I.8, Figure I.20 |
| Rule | 1; the samples are not affected |
| Tests and fixtures | `src/jp2/tests/uuid_info.rs` |
| Decided | 2026-11-01 |

ISO/IEC 15444-1 is the reference for their contents. Neither affects the
samples. `jp2i` contents are returned as bytes: their format is reserved for
ISO, so nothing about them is checked, and the `ihdr` `IPR` flag is not held to
their presence.

A `uinf` is reported only when it is well formed, and a malformed one is
left out of `Jp2Metadata::uuid_info` as a whole: the decode goes on, as it
does in OpenJPEG, whose `opj_decompress` decodes every malformed variant.
Nothing partial is reported. Well formed means:

- Its contents are whole boxes that fill it exactly. A child box that
  overruns the `uinf`, has length 0, a length of 2..7, an `XLBox` below 16
  or past the `uinf`, or 1..7 bytes left after the last child make it
  malformed. A `uinf` whose own length is bad is a top-level fault, handled
  like any other box's.
- One `ulst` and one `url `, in either order. Figure I.20 shows `ulst`
  first, but I.7.3 does not require it, so the order is not checked. A
  missing or second `ulst` or `url ` makes it malformed. Other boxes inside
  are ignored (I.8).
- The `ulst` holds its 2-byte `NU` and exactly `NU` UUIDs ("the number of
  UUIDi fields shall be the same as the value of the NU field").
- The `url ` holds at least its `VERS` and `FLAG` (4 bytes).

Three requirements are reported rather than checked: `VERS` and `FLAG`
"shall be 0", and `LOC` is "a null terminated string of UTF-8 characters".
`UuidInfo` keeps the version, flags and location bytes as stored, and
`UuidInfo::location_str` returns `None` for a location that is not such a
string.

The boxes are read wherever `xml ` and `uuid` are collected: at the top level
before the codestream, and after it as far as OpenJPEG's walk there goes. A
`uinf` or `jp2i` inside `jp2h` or another superbox is not read. No real file
in the corpus carries either box.

## The `rreq` box

| | |
| - | - |
| This decoder | reports the first top-level `rreq` as `Jp2Metadata::reader_requirements` when it is well formed |
| OpenJPEG 2.5.0 | has no handler for it |
| Standard | ISO/IEC 15444-2 M.11.1 |
| Rule | 1; the samples are not affected |
| Tests and fixtures | `src/jp2/tests/rreq.rs`; files 5 and 7 of the Part 4 set |
| Decided | not recorded |

ISO/IEC 15444-2 M.11.1 is the reference for the Reader Requirements box's
layout: `ML`, then `FUAM` and `DCM` of `ML` bytes each, `NSF` standard features
(`SF` and an `ML`-byte `SM`), and `NVF` vendor features (a 16-byte `VF` and an
`ML`-byte `VM`). The first top-level `rreq`, before or after the codestream, is
reported when it holds exactly those fields. One that is cut short or has bytes
left over gives `None` and the decode goes on, as in OpenJPEG:
`opj_decompress` decodes `file5.jp2` with its `NSF` raised to 65535, or its
`ML` to 255, to the same samples as the unmodified file. The values (an `ML`
outside 1, 2, 4 and 8, an unknown feature) are reported, not checked. Files 5
and 7 of the Part 4 set carry an `rreq`.

## The `asoc` box

| | |
| - | - |
| This decoder | reports each `xml ` box inside a top-level `asoc` as `Jp2Metadata::asoc_xml`, with the labels of the `asoc` boxes around it |
| OpenJPEG 2.5.0 | skips it |
| Standard | ISO/IEC 15444-2 M.11.3 (association box), M.11.13 (label box) |
| Rule | 1; the samples are not affected |
| Tests and fixtures | `src/jp2/tests/asoc.rs`; `byte_with_xmp.jp2` and `small_200ppcm.jp2` in `tests/fixtures/jp2_real` |
| Decided | 2026-12-09 (#852) |

GMLJP2 puts its GML in an `xml ` box inside an `asoc` labeled
`gml.root-instance`, itself inside one labeled `gml.data`, and GDAL reads it
from there. The first box of an `asoc` says what the rest are about; when it
is a `lbl `, its contents are a step of the label path. Nothing in an `asoc`
can fail a decode, as OpenJPEG never reads it: a child that does not fit
ends the read of that `asoc` and is counted in `AsocXml::left_out`, as are an
`asoc` more than 8 deep, each `xml ` box past the first 4096, and an `asoc`
of length 0 at the end of the file, which is not read: its contents change as
a stream grows, and leaving it out of every read keeps
`IncrementalDecoder::header` the same as `read_header`. The boxes are
read wherever `xml ` and `uuid` are collected: at the top level before the
codestream, and after it as far as OpenJPEG's walk there goes.

## Some of the components, under the color transform

| | |
| - | - |
| This decoder | decodes components 0, 1 and 2 together when `DecodeOptions::components` asks for any of them, applies the color transform, and returns the ones asked for: those components of the whole decode |
| OpenJPEG 2.5.0 | skips the color transform whenever a component list is set, even `-c 0,1,2`, and returns the components before it (`opj_tcd_mct_decode`, `tcd.c:2054`: `if (l_tcp->mct == 0 \|\| p_tcd->used_component != NULL) return OPJ_TRUE;`) |
| Standard | ISO/IEC 15444-1 G.2 (RCT) and G.3 (ICT): the image's components 0, 1 and 2 are the output of the inverse transform, which needs all three of its inputs |
| Rule | 1 |
| Tests and fixtures | `tests/decode_window.rs` on `tests/fixtures/window/tiled_53.j2k` and `tiled_97.j2k` |
| Decided | 2026-11-15, #216: return the full-decode values |

Under `-c`, OpenJPEG writes Y, Cb and Cr where the whole decode has red, green
and blue. `scripts/gen-window-fixtures.py` checks that its `-c` output differs
from the whole decode's components on both codestreams with the transform, and
records the whole decode's components as the oracle there. On
`tiled_53_nomct.j2k`, which has no transform, the two agree and the oracle is
OpenJPEG's `-c` output.

Kakadu's default output-component mode does the same as this decoder: a
subset of the components comes out after the color transform. Its
`-codestream_components` option is the opt-in for the values before it.

## sRGB from sub-sampled sYCC in a window

| | |
| - | - |
| This decoder | refuses `ColorOutput::Srgb` with a `DecodeOptions::region` of a window or a tile when the sYCC chroma is sub-sampled (4:2:0 or 4:2:2) and the decoded area differs from the image area on the reference grid, as `Unsupported`; an area equal to the image (a window that covers the whole image, or the only tile) decodes as the plain decode does, at any reduction |
| OpenJPEG 2.5.0 | `opj_decompress -d` or `-t` with sYCC output converts the decoded area alone: it replicates the chroma by the parity of the area's origin, so the result is not the crop of the whole image's conversion |
| Standard | silent: the sYCC conversion and decode options are outside it |
| Rule | 3 |
| Tests and fixtures | `tests/decode_window.rs` (`srgb_from_sub_sampled_sycc_refuses_a_window`, `srgb_from_sub_sampled_sycc_decodes_an_area_equal_to_the_image`, `srgb_from_tiled_sycc_refuses_a_tile`), `tests/fixtures/jp2_sycc_420_*.jp2`, `jp2_sycc_422_*.jp2`, `jp2_sycc_420_tiled.jp2` |
| Decided | 2026-11-15, #216, #374 |

A window should hold the samples of the whole decode at the same place, and
here neither OpenJPEG's answer nor a conversion keyed on the window gives
them. Converting with the whole image's chroma phase would; until that is
built, the decode refuses. sRGB output that does not replicate chroma (RGB,
gray, sYCC at full resolution, ICC) works with a window.

## Streams `opj_compress` writes that OpenJPEG then decodes wrong

Two `opj_compress` 2.5.0 encodes produce a stream that `opj_decompress` decodes
with exit 0 to a wrong image, and this decoder refuses. Neither is a decoder
bug. Both fixtures are in `tests/fixtures/opj_encoder_bugs/`, with the
commands and the OpenJPEG output ([its
README](../tests/fixtures/opj_encoder_bugs/README.md)).

### `-TP` with mixed sub-sampling and explicit precincts

| | |
| - | - |
| This decoder | strict refuses as `Codestream`; with `strict` off it returns OpenJPEG's image, and reports `MissingPackets` for the tile |
| OpenJPEG 2.5.0 | decodes with exit 0 and no warning; a component is a constant plane |
| Standard | B.9: the tile has a packet for every precinct of every component; B.11 lets whole packets be dropped from the end of a tile |
| Rule | 3 |
| Tests and fixtures | `tests/opj_encoder_bugs.rs`; `tests/fixtures/opj_encoder_bugs/tp_mixed_subsampling.*` |
| Decided | not recorded |

`opj_compress -i tp_mixed_subsampling.source.raw -o tp_mixed_subsampling.j2k
-F 32,32,2,8,u@1x2:2x1 -n 1 -p CPRL -c [16,16] -TP R` writes four tile-parts.
The last two hold no packets, and no packet of component 1 is written anywhere.
`opj_decompress` returns component 1 as the constant 128, and 509 of the 1024
samples differ from the encoder input (component 0 is exact). This decoder
refuses the tile: "the data of tile 0 ends before the last packet". With
`strict` off it decodes the packets that exist, and its samples equal
OpenJPEG's, all 1024 of them; the report holds one `MissingPackets` entry with
no complete layer, and `is_complete` is false.

Component 1's missing packets are the last ones of the CPRL tile, so the file
is not out of the standard in every reading: B.11 lets "any number of whole
packets (in order)" be dropped from the end of a tile. It is the strict decode
refusing missing data, as it refuses a tile cut short, and partial decode
accepts it with the missing packets reported.

The fault is in the encoder's `-TP` split of a position-based order over
components with mixed sub-sampling and explicit precincts. Wrong samples out of
1024, measured against the encoder input with the committed source and
`-F 32,32,2,8,u@1x2:2x1 -n 1 -p <order> -c [16,16]`:

| Order | `-TP R` | `-TP L` | `-TP C` | no `-TP` |
| ----- | ------- | ------- | ------- | -------- |
| CPRL | 509 | 509 | 0 | 0 |
| PCRL | 256 | 256 | 256 | 0 |
| RPCL | 0 | 256 | 256 | 0 |
| LRCP | 0 | 0 | 0 | 0 |
| RLCP | 0 | 0 | 0 | 0 |

A position-based order comes out wrong unless `-TP` splits on the order's
outermost axis (`-TP C` for CPRL, `-TP R` for RPCL). PCRL starts with the
position, which `-TP` cannot split on, so it is always wrong. The layer-first
and resolution-first orders are right. In all 7 wrong cases strict refuses
(`Codestream`) and strict off returns OpenJPEG's image, with the tile reported
incomplete; the 8 right cases with `-TP` and the 5 without it decode as
they should. Without `-c`, and with uniform sub-sampling, the CPRL `-TP R`
encode decodes to the encoder input.

### More than 255 tile-parts

| | |
| - | - |
| This decoder | strict refuses as `Codestream`; with `strict` off it also refuses as `Codestream`, so it never returns OpenJPEG's image |
| OpenJPEG 2.5.0 | warns "Non conformant codestream TPsot==TNsot" and decodes with exit 0 |
| Standard | A.4.2: `TPsot` and `TNsot` are one byte each, and a `TNsot` of 0 means the count is not stated |
| Rule | 3 |
| Tests and fixtures | `tests/opj_encoder_bugs.rs`; `tests/fixtures/opj_encoder_bugs/tp_over255.*` |
| Decided | not recorded |

`opj_compress -i tp_over255.source.raw -o tp_over255.j2k -F 68,64,1,8,u@1x1
-n 1 -p RPCL -c [4,4] -TP C` writes 272 tile-parts for one tile. `TNsot` is
the count mod 256, so 16, and `TPsot` wraps the same way (the last part has
`TPsot` 15). `opj_decompress` takes the file for the Photoshop shape
([`TPsot == TNsot`](#tpsot--tnsot)) and returns an image with 4062 of the 4352
samples wrong. With 256 tile-parts the same encode decodes to the source:
`TNsot` is then 0, which says the count is not stated.

This decoder applies the same count correction, so the declared count is 17.
In strict mode the 18th part (`TPsot` 17) is then past the declared count, and
the file is refused ("tile 0 tile-part 17 of a declared 16 tile-parts, 17 with
the `TPsot == TNsot` correction"). With
`strict` off the count is advisory and the walk reads on, but at the 257th part
`TPsot` reads 0 where 256 parts were read, which is refused whatever `strict`
is ("tile 0 tile-part index is 0, but 256 of its tile-parts have been read").
So the strict-off decode returns no image for this file, where for the
mixed sub-sampling file it returns OpenJPEG's.

## The image origin under a reduction

| | |
| - | - |
| This decoder | `Image::x_offset` and `y_offset` are on the grid of `width` and `height`: `ceil(XOsiz / 2^r)` under a reduction of `r`, and a window's or tile's corner reduced the same way |
| OpenJPEG 2.5.0 | keeps `opj_image_comp_t.x0` and `y0` at full resolution under `opj_set_decoded_resolution_factor`, and reduces only `w` and `h` (`opj_j2k_update_image_dimensions`) |
| Standard | ISO/IEC 15444-1 B.5: a reduced resolution's bounds are `ceil(x / 2^r)` of the full-resolution ones |
| Rule | 1 |
| Tests and fixtures | `tests/image_origin.rs` on `offset_*_lossless.j2k`, `jp2_sycc_*.jp2` and the conformance corpus; the `window_crop` fuzz target |
| Decided | 2026-11-17, #254 (the encoder plan, `docs/roadmap-phase5.md` decision 1) |

This is reported metadata. The samples and each component's `width` and
`height` match OpenJPEG's. Measured through libopenjp2 2.5.0:
`offset_odd_lossless.j2k` (origin (5, 3)) at reduction 2 gives
`x0 = 5, y0 = 3` in OpenJPEG and `(2, 1)` here. The window `(11, 7, ...)` at
reduction 2 gives `x0 = 11, y0 = 7` in OpenJPEG and `(3, 2)` here.

With the origin on the same grid as the size, `x_offset..x_offset + width` is
the image area, so a caller (the encoder included) can work out each
component's size, `ceil((x_offset + width) / dx) - ceil(x_offset / dx)`, and
the wavelet's parity from the `Image` alone. With OpenJPEG's full-resolution
origin, those formulas give the wrong sizes.
