# Performance

This page compares the speed and peak memory of this decoder with OpenJPEG,
Grok, OpenJPH and hayro-jpeg2000 on the same files. It names the release it
measured, the machine, every version and build flag, and the commands, so you
can repeat it. Kakadu is left out because it is commercial.

Measured commit: `d733b48` of `main`, which is the rust-j2k 0.5.0 code plus
the changes toward 0.6.0 (`Cargo.toml` reads 0.5.0), and hayro-jpeg2000
0.5.0. Every table on this page was measured again on that one commit, in one
sitting. The only change after it is a `perf stat` mode in `tools/perf/run.py`,
which does not touch the decoder. The other decoders' versions are the ones in
[Decoders and builds](#decoders-and-builds), unchanged.

Two kinds of number follow. The instruction counts do not depend on the load
of the machine. The wall-clock times do, and this machine is shared: the
one-minute load average was 3.3 to 5.6 while they were measured (see
[Machine](#machine)). The load came from other jobs, mostly at low priority,
on a 16-thread CPU. The one-thread command-line times over 20 ms are within
9% of the earlier measurements of the 0.5.0 release candidate, which were
taken at a load of 0.4 to 2.2; but a time here is a guide, not an exact
figure. Where this page says one decoder is faster than another, read the
instruction counts first and the
times second, and remember that a count is not a time.

## Results

In the wall-time tables each cell is `time / peak MiB`, and an in-process
cell is the time alone; an instruction cell is the count alone. A blank cell says why in the notes below the table. Command-line decoders are
measured as processes with their start-up and file I/O taken off (see
[Method](#method)); the in-process rows are the decode call alone. The
instruction tables come first; the times come after them.

### Instruction counts

This is the headline measure. Each cell is the number of user-space
instructions one decode retires, in millions, from `perf stat -e
instructions:u`: the median of 7 runs, summed over the decoder's threads,
with the count of the same decoder on the 8 x 8 start-up file taken off (the
same subtraction as for the times). An in-process cell is one decode: a run
of two decodes after the warm-up minus a run of one. A count is a proxy for
time, not the time: two decoders that retire the same number of instructions
can take different times (cache misses, branch misses, vector code that
retires fewer instructions per sample), so compare counts of one decoder
across commits or files, and read ratios between decoders as a guide, not as
speed. What a count has over a time is that it does not depend on the load of
the machine: the 7 runs of a cell agree to within 0.5% on every cell over
100 million instructions, where the wall times of the same runs varied by
several percent. The table was measured at a one-minute load average of 3.34 before and 3.61
after.

#### Part 1 files

| File | OpenJPEG 1 thread | OpenJPEG all cores | Grok 1 thread | Grok all cores | rust-j2k CLI | rust-j2k in process | hayro CLI | hayro in process |
| ---- | ----------------- | ------------------ | ------------- | -------------- | ------------ | ------------------- | --------- | ---------------- |
| `p0_07` | 9,369.2 | 9,736.7 | 6,450.8 | 6,486.4 | 9,498.1 | 9,309.1 | 8,887.2 | 8,887.1 |
| `p0_08` | 4,025.6 | 4,069.6 | 2,530.5 | 2,533.1 | 4,385.1 | 4,314.1 | 4,211.7 | 4,211.8 |
| `p0_05` | 881.5 | 887.5 | 861.2 | 886.2 | 1,426.1 | 1,389.4 | 1,415.2 | 1,415.3 |
| `p1_03` | 766.9 | 773.0 | 774.6 | 800.7 | 1,295.2 | 1,259.1 | 1,855.3 | 1,855.4 |
| `file7.jp2` | 1,179.0 | 1,192.2 | 867.3 | 867.8 | 1,452.8 | 1,439.0 | not converted to sRGB | not converted to sRGB |
| GRIB2-shaped | 732.1 | 742.3 | 393.8 | 394.2 | 687.6 | 672.1 | 695.6 | 695.7 |
| `regular_latlon` | 0.8 | 1.1 | 1.7 | 1.8 | 0.9 | 1.0 | 1.0 | 1.1 |
| tiled 2048, whole | 373.3 | 403.0 | 482.0 | 488.7 | 602.9 | 544.3 | 423.9 | 424.0 |

#### Window and tile of the tiled file

| Region | OpenJPEG 1 thread | OpenJPEG all cores | Grok 1 thread | Grok all cores | rust-j2k CLI | rust-j2k in process |
| ------ | ----------------- | ------------------ | ------------- | -------------- | ------------ | ------------------- |
| 256 x 256 window across four tiles | 16.8 | 17.0 | 22.7 | 23.3 | 25.2 | 24.4 |
| 64 x 64 window inside one tile | 3.6 | 3.7 | 4.8 | 5.0 | 6.4 | 6.5 |
| tile 27 | 6.4 | 7.0 | 5.8 | 6.2 | 10.3 | 9.5 |

#### HTJ2K files

| File | OpenJPEG 1 thread | OpenJPEG all cores | Grok 1 thread | Grok all cores | OpenJPH | rust-j2k CLI | rust-j2k in process |
| ---- | ----------------- | ------------------ | ------------- | -------------- | ------- | ------------ | ------------------- |
| `ds0_ht_01_b11` | 2.1 | 2.5 | 1.2 | 1.4 | 0.7 | 2.9 | 2.8 |
| `hifi_ht1_02` | 25.6 | 26.7 | 5.6 | 8.8 | 3.7 | 12.8 | 12.1 |
| `ds1_ht_05_b11` | 195.2 | 270.5 | 584.7 | 754.3 | cannot decode | 249.0 | 242.7 |
| `ds1_ht_04_b9` | 464.7 | 483.3 | 70.5 | 120.8 | wrong image (tile-part `QCD`) | 113.3 | 97.9 |
| `ds0_hm_15_b8` (MIXED) | cannot decode | cannot decode | 7.8 | 8.3 | cannot decode | 16.1 | 15.3 |
| `ds0_hm_06_b11` (MIXED) | cannot decode | cannot decode | 12.8 | 18.4 | cannot decode | 20.4 | 18.3 |
| `ds1_ht_02_b11` | cannot decode | cannot decode | 67.7 | 117.1 | cannot decode | 151.8 | 139.0 |
| `ds0_ht_05_b11` | cannot decode | cannot decode | 213.8 | 238.7 | cannot decode | 540.3 | 503.2 |
| `ds0_ht_07_b16` | cannot decode | cannot decode | 1,139.2 | 1,138.4 | cannot decode | 2,569.2 | 2,380.7 |
| generated 2048 x 2048 gray | 379.0 | 381.0 | 182.4 | 182.8 | 121.9 | 452.0 | 393.2 |

The counts for the decoders that start threads (OpenJPEG and Grok on all
cores) are a little higher than on one thread, as the threads do extra
work. On one thread, rust-j2k retires about as many instructions as OpenJPEG
on `p0_07`, `p0_08` and the GRIB2-shaped file, and 1.6x to 1.7x as many on
`p0_05`, `p1_03` and the tiled file; Grok retires 1.25x to 1.75x fewer than
rust-j2k on every Part 1 file. On the HTJ2K files Grok retires 2.2x to 2.5x
fewer instructions than rust-j2k on `ds1_ht_02_b11`, `ds0_ht_05_b11`,
`ds0_ht_07_b16` and the generated file, and OpenJPH 3.7x fewer on the
generated file.

### Wall time

Milliseconds of wall time per decode, the median of 7 runs, net of the
start-up run. The one-minute load average was 3.61 before the table and 5.46
after (load varied during the run; see the note under Load).

#### Part 1 files

| File | OpenJPEG 1 thread | OpenJPEG all cores | Grok 1 thread | Grok all cores | rust-j2k CLI | rust-j2k in process | hayro CLI | hayro in process |
| ---- | ----------------- | ------------------ | ------------- | -------------- | ------------ | ------------------- | --------- | ---------------- |
| `p0_07` | 1268.0 / 57.3 | 769.0 / 57.3 | 1176.8 / 47.4 | 254.3 / 49.0 | 1285.7 / 58.9 | 1248.6 | 1164.0 / 70.2 | 1170.6 |
| `p0_08` | 603.5 / 29.4 | 238.1 / 34.2 | 486.3 / 23.4 | 106.9 / 24.5 | 604.4 / 31.5 | 581.2 | 550.5 / 45.0 | 569.3 |
| `p0_05` | 171.3 / 18.5 | 31.1 / 18.9 | 172.3 / 17.5 | 31.5 / 18.7 | 206.6 / 18.4 | 199.4 | 195.4 / 33.9 | 193.9 |
| `p1_03` | 139.0 / 20.1 | 27.9 / 20.4 | 148.9 / 29.2 | 30.9 / 30.2 | 177.5 / 19.9 | 169.0 | 222.4 / 34.9 | 221.0 |
| `file7.jp2` | 164.9 / 14.1 | 64.2 / 15.0 | 147.5 / 22.0 | 43.0 / 22.9 | 182.4 / 12.0 | 180.9 | not converted to sRGB | not converted to sRGB |
| GRIB2-shaped | 105.4 / 10.4 | 50.1 / 11.0 | 85.2 / 17.2 | 29.3 / 18.2 | 103.1 / 9.5 | 103.9 | 96.5 / 17.0 | 99.8 |
| `regular_latlon` | 0.3 / 5.6 | 0.1 / 5.8 | 0.5 / 10.8 | 0.5 / 11.6 | 0.3 / 3.0 | 0.1 | 0.2 / 2.6 | 0.1 |
| tiled 2048, whole | 48.1 / 22.1 | 42.7 / 22.4 | 57.0 / 21.8 | 34.6 / 23.3 | 70.9 / 19.5 | 56.4 | 51.3 / 23.2 | 49.8 |

#### Window and tile of the tiled file

Only decoders that can decode a region have these rows. OpenJPH reads HT
files only, and hayro-jpeg2000 has no region decode.

| Region | OpenJPEG 1 thread | OpenJPEG all cores | Grok 1 thread | Grok all cores | rust-j2k CLI | rust-j2k in process |
| ------ | ----------------- | ------------------ | ------------- | -------------- | ------------ | ------------------- |
| 256 x 256 window across four tiles | 3.1 / 6.6 | 1.5 / 6.6 | 3.6 / 11.6 | 2.7 / 12.9 | 3.2 / 3.7 | 2.6 |
| 64 x 64 window inside one tile | 1.1 / 6.2 | 0.6 / 6.3 | 1.0 / 11.0 | 0.8 / 11.9 | 1.0 / 3.3 | 0.7 |
| tile 27 | 1.3 / 6.1 | 1.0 / 6.1 | 1.2 / 11.1 | 0.5 / 11.4 | 1.4 / 3.5 | 1.0 |

#### HTJ2K files

Median and minimum agree within 4% for the one-thread command-line cells
over 20 ms. The all-core cells and the in-process cells differ more, by up
to 15%.

| File | OpenJPEG 1 thread | OpenJPEG all cores | Grok 1 thread | Grok all cores | OpenJPH | rust-j2k CLI | rust-j2k in process |
| ---- | ----------------- | ------------------ | ------------- | -------------- | ------- | ------------ | ------------------- |
| `ds0_ht_01_b11` | 0.3 / 5.7 | 0.4 / 5.9 | 0.5 / 10.9 | 0.1 / 11.3 | 0.2 / 5.4 | 0.4 / 3.0 | 0.2 |
| `hifi_ht1_02` | 2.4 / 5.8 | 2.8 / 5.8 | 1.1 / 12.0 | 2.2 / 15.7 | 0.7 / 5.4 | 1.5 / 3.2 | 1.2 |
| `ds1_ht_05_b11` | 23.5 / 11.3 | 92.7 / 11.4 | 89.6 / 47.8 | 53.5 / 88.6 | cannot decode | 27.2 / 6.4 | 27.6 |
| `ds1_ht_04_b9` | 31.4 / 9.8 | 51.2 / 9.8 | 11.6 / 22.6 | 23.9 / 85.5 | wrong image (tile-part `QCD`) | 11.4 / 7.0 | 9.4 |
| `ds0_hm_15_b8` (MIXED) | cannot decode | cannot decode | 1.3 / 11.5 | 0.8 / 11.6 | cannot decode | 1.7 / 3.2 | 1.5 |
| `ds0_hm_06_b11` (MIXED) | cannot decode | cannot decode | 2.2 / 11.7 | 3.2 / 18.0 | cannot decode | 2.4 / 3.9 | 1.8 |
| `ds1_ht_02_b11` | cannot decode | cannot decode | 6.9 / 13.6 | 4.7 / 14.7 | cannot decode | 16.1 / 8.1 | 13.2 |
| `ds0_ht_05_b11` | cannot decode | cannot decode | 21.2 / 18.6 | 11.1 / 19.8 | cannot decode | 57.9 / 18.2 | 50.8 |
| `ds0_ht_07_b16` | cannot decode | cannot decode | 122.2 / 65.3 | 54.7 / 72.5 | cannot decode | 253.8 / 59.7 | 205.9 |
| generated 2048 x 2048 gray | 43.1 / 22.3 | 22.4 / 23.9 | 18.4 / 20.0 | 9.9 / 22.1 | 13.6 / 6.9 | 55.1 / 27.6 | 51.4 |

hayro-jpeg2000 does not read HTJ2K: it stops on the first code-block style it
does not know, so it has no column here.

### Incremental decoder

`IncrementalDecoder` fed in 64 KB pieces, with `refine` called after each,
and `finish` at the end, against one `decode_with` of the same bytes. No
other decoder here has an incremental API, so there is nothing to compare it
with. Each row first checks that `finish` after the pieces gives the same
samples as one decode (it does, on both files). Times are medians of 9 runs,
at a one-minute load average of 5.46 before and 5.64 after. Each round times
one decode and then one fed decode; the last column is the range of that
pair's ratio over the 9 rounds (`run.py incremental --runs 9` prints it). The
`ds0_ht_05_b11` range is wide (2.73 to 3.86) because of the load; the
`GRIB2-shaped` range is not.

| File | One decode, ms | 64 KB pieces, ms | Ratio | Ratio over the 9 rounds |
| ---- | -------------- | ---------------- | ----- | ----------------------- |
| GRIB2-shaped | 99.5 | 251.1 | 2.52 | 2.47 to 2.55 |
| `ds0_ht_05_b11` | 50.9 | 166.0 | 3.26 | 2.73 to 3.86 |

The decoder tries to decode again only when the bytes fed have doubled since
the last try (see [`incremental-decoding.md`](incremental-decoding.md)), so
the extra time comes with the tries, not with the number of pieces.

### Files more than 2x slower than OpenJPEG

None, on the medians. On the files OpenJPEG decodes, the single-thread
command-line time of rust-j2k is between 0.36x and 1.5x of OpenJPEG's. The
slowest are the tiled 2048 file whole (1.47x), `p1_03` (1.28x) and, of the
HTJ2K files, the generated one (1.28x: 55 ms against 43 ms; in process,
51 ms). By instruction count the ratios are 1.6x, 1.7x and 1.2x, and none is
above 2x. The HTJ2K files that decode in a few milliseconds have ratios
within the noise (see Small files below). On the files OpenJPEG cannot decode
there is no OpenJPEG time to compare with.

### Notes

Times in these notes are the net command-line times in the wall-time tables,
on one thread unless said otherwise.

- **Against OpenJPEG.** On the Part 1 files rust-j2k is within 11% of
  OpenJPEG on one thread for the large lossless files (`p0_07`, `p0_08`,
  `file7.jp2`, GRIB2-shaped), 21% to 47% slower on `p0_05`, `p1_03` and the
  tiled file. By instruction count it is level on `p0_07`, `p0_08` and the
  GRIB2-shaped file, 1.2x on `file7.jp2` and 1.6x to 1.7x on `p0_05`,
  `p1_03` and the tiled file, so on those three it also retires more
  instructions, but the extra work costs less than its share of the time. On the
  HTJ2K files it decodes `ds1_ht_04_b9` in a third of the time (11.4 ms
  against 31.4 ms; a quarter of the instructions) and `ds1_ht_05_b11` in
  1.16x the time (1.28x the instructions). All of these are single-threaded;
  OpenJPEG with all cores is 1.1x to 5.5x faster than OpenJPEG on one thread
  on the Part 1 files (the tiled file is the 1.1x) and slower on the
  multi-tile HTJ2K files (`ds1_ht_05_b11`, `ds1_ht_04_b9`), where its threads
  cost more than they save.
- **Against Grok.** Grok on one thread is 1.1x to 1.2x as fast as rust-j2k on
  the Part 1 files, and retires 1.25x to 1.75x fewer instructions. On four of
  the larger HTJ2K files it is faster: 2.3x on `ds1_ht_02_b11`, 2.7x on
  `ds0_ht_05_b11`, 2.1x on `ds0_ht_07_b16` and 3.0x on the generated file
  (2.2x to 2.5x fewer instructions on the same four). On `ds1_ht_04_b9` the
  two have the same time (11.4 ms against 11.6 ms), though Grok retires 1.6x
  fewer instructions; on `ds1_ht_05_b11` rust-j2k is 3.3x faster and retires
  2.3x fewer. This decoder's HT path is the slow part where it loses.
- **Against OpenJPH.** On the generated file OpenJPH is 4.0x faster than
  rust-j2k (13.6 ms against 55.1 ms; 3.7x fewer instructions), and uses a
  quarter of the memory. It decodes only two conformance files, both too
  small to time (below).
- **Against hayro-jpeg2000.** On the Part 1 files hayro-jpeg2000 is within
  about 25% of rust-j2k either way, except on the tiled file where it is
  1.38x faster: faster on `p0_07`, `p0_08`, `p0_05`, the GRIB2-shaped file
  and the tiled file, slower on `p1_03` (1.25x). Its instruction counts are
  within 7% of rust-j2k's on the same files except `p1_03` (1.4x more) and the
  tiled file (1.4x fewer). Its output is 8-bit, so on
  the 12-bit files (`p0_07`, `p0_08`) and the 16-bit GRIB2-shaped file the
  work it does is not the same work. It uses more memory than rust-j2k on
  every file but the tiny `regular_latlon`.
- **Memory.** On the Part 1 files the peaks differ by up to 1.9x on the
  larger files, and no decoder is lowest throughout. On the tiny
  `regular_latlon` Grok is 3.6x rust-j2k (10.8 MiB against 3.0). rust-j2k is
  lowest on `file7.jp2` (12.0 MiB; OpenJPEG 14.1, Grok 22.0), the
  GRIB2-shaped file (9.5; 10.4 and 17.2), the tiled file (19.5; 22.1 and
  21.8) and, by 1%, `p1_03` (19.9; OpenJPEG 20.1, Grok 29.2). It is level
  with OpenJPEG on `p0_05` (18.4 and 18.5; Grok 5% lower at 17.5). Grok is
  20% lower on `p0_07` (47.4 MiB against 58.9) and 26% lower on `p0_08`
  (23.4 against 31.5). A window or one tile takes about half of OpenJPEG's
  peak and about a third of Grok's. On the HTJ2K conformance files rust-j2k's
  peak is the lowest of the decoders that decode the file: by 2% on
  `ds0_ht_05_b11` (18.2 MiB against 18.6 for Grok), 9% on `ds0_ht_07_b16`,
  and 1.4x to 3.6x on the rest. On the generated HTJ2K file it is the
  highest: 27.6 MiB against 22.3 for OpenJPEG, 20.0 for Grok and 6.9 for
  OpenJPH.
- **Small files.** For files that decode in a few milliseconds the
  command-line time is mostly process start-up, and subtracting the start-up
  run leaves noise: differences under about 2 ms there (`regular_latlon`,
  `ds0_ht_01_b11`, `hifi_ht1_02`, `ds0_hm_*`, the windows and tile 27) mean
  nothing, and a net of 0.0 means the decode was lost in the start-up run.
  The in-process column is the more reliable one for them, and so is the
  instruction count.
- **Load.** The one-minute load average was 3.34 before and 3.61 after the
  instruction table, 3.61 before and 5.46 after the wall-time table, and 5.46
  before and 5.64 after the incremental table. The earlier measurements were
  taken at 0.44 to 2.15 and are not repeated here. The wall times of the
  large files are close to those, which suggests the load did not slow the
  decoders much (a 16-thread CPU with a few busy low-priority threads), but
  that is a guess: only the instruction counts are independent of it. The
  cells most exposed to it are the all-core ones of OpenJPEG and Grok, which
  compete for the cores.
- **Cells that moved more than 10%.** Against the earlier tables, the cells
  that moved by more than 10% and 0.3 ms are: the small cells listed under
  Small files (a millisecond or two, noise from the start-up subtraction,
  including `hifi_ht1_02` in process from 2.9 to 1.2 ms, where the old value
  was above the command-line time); the all-core cells of Grok and OpenJPEG
  on several files (for example Grok on `ds1_ht_05_b11`, 41.6 to 53.5 ms, and
  on `p0_05`, 26.4 to 31.5 ms), which depend on the load; Grok on one thread
  on `ds1_ht_04_b9` (14.3 to 11.6 ms, -19%) and on the 256 x 256 window (2.1
  to 3.6 ms); rust-j2k in process on `ds1_ht_04_b9` (7.8 to 9.4 ms, +21%, the
  minimum was 8.0) and on the generated file (45.0 to 51.4 ms, +14%; the
  command-line cell moved +8.5%, and so did OpenJPEG's, +7%, so load is the
  likely cause); and rust-j2k's peak memory on `p1_03` (25.6 to 19.9 MiB),
  likely from the change that holds a code-block's codeword segments more
  compactly (#586), not bisected. The instruction counts have no earlier values to compare with.

## Output check

Every decoder's output was compared with the oracle before it was timed. A
decoder whose image was wrong has a note here and no time above.

The oracle is `opj_decompress` 2.5.0, writing PGX. OpenJPEG 2.5.0 does not
decode most of the HTJ2K conformance files: it refuses the MIXED code-block
set and fails on the others listed below. For those the oracle is the
ISO/IEC 15444-4 reference image that `tests/fixtures/conformance/ht/` holds,
and a lossy result counts as right inside the bound that manifest gives.
Lossless files must match exactly. For a lossy file against OpenJPEG, a peak
absolute error (PAE) of 5 or less counts as right, the loosest bound the
test suite uses for a lossy file (16-bit).

`PAE n` is the largest difference of any sample, over all components.

| File | Oracle | OpenJPEG | Grok | OpenJPH | rust-j2k | hayro-jpeg2000 |
| ---- | ------ | -------- | ---- | ------- | -------- | -------------- |
| `p0_07` | OpenJPEG | exact | exact | n/a | exact | exact |
| `p0_08` | OpenJPEG | exact | exact | n/a | exact | exact |
| `p0_05` | OpenJPEG | exact | PAE 1 | n/a | PAE 1 | PAE 1, but see notes |
| `p1_03` | OpenJPEG | exact | PAE 1 | n/a | PAE 1 | PAE 1, but see notes |
| `file7.jp2` | OpenJPEG | exact | exact | n/a | exact | PAE 24574: not converted to sRGB (`colr` METH 2) |
| GRIB2-shaped | OpenJPEG | exact | exact | n/a | exact | exact |
| `regular_latlon` | OpenJPEG | exact | exact | n/a | exact | exact |
| tiled 2048, whole and the three regions | OpenJPEG | exact | exact | n/a | exact | exact (whole only) |
| `ds0_ht_01_b11` | OpenJPEG | exact | exact | exact | exact | cannot decode |
| `hifi_ht1_02` | OpenJPEG | exact | PAE 1 | PAE 1 | PAE 1 | cannot decode |
| `ds1_ht_05_b11` | OpenJPEG | exact | PAE 1 | cannot decode (2 layers) | PAE 1 | cannot decode |
| `ds1_ht_04_b9` | OpenJPEG | exact | PAE 1 | wrong image, PAE 956 | PAE 1 | cannot decode |
| `ds0_hm_15_b8` | ISO reference | cannot decode (MIXED) | exact | cannot decode (MIXED) | exact | cannot decode |
| `ds0_hm_06_b11` | ISO reference | cannot decode (MIXED) | PAE 367, in bound | cannot decode (MIXED) | PAE 367, in bound | cannot decode |
| `ds1_ht_02_b11` | ISO reference | cannot decode | PAE 3, in bound | cannot decode (2+ layers) | PAE 2, in bound | cannot decode |
| `ds0_ht_05_b11` | ISO reference | cannot decode | PAE 2, in bound | cannot decode (2+ layers) | PAE 2, in bound | cannot decode |
| `ds0_ht_07_b16` | ISO reference | cannot decode | exact | cannot decode (2+ layers) | exact | cannot decode |
| generated 2048 x 2048 gray | OpenJPEG | exact | exact | exact | exact | cannot decode |

What the notes in the table mean:

- OpenJPH 0.33.0 decodes one quality layer and ignores a `QCD` marker inside a
  tile part. `ds1_ht_04_b9` has such markers, so OpenJPH decodes it to a wrong
  image and is not timed on it. It also does not read the MIXED code-block
  style, and its raw output cannot be a color-transformed 3-component file,
  so it writes PPM for those.
- hayro-jpeg2000 gives each component back at the full image size, so for the
  two files with sub-sampled chroma (`p0_05`, `p1_03`) only the two full-size
  components are compared. It writes every component unsigned, so the signed
  12-bit files were compared after adding 2048 to the oracle. It does not
  convert `file7.jp2` to sRGB, which is why it differs from OpenJPEG's output
  there. It is not timed on that file.
- hayro-jpeg2000's 8-bit output (`data_u8`) is what it timed here. On the
  12-bit and 16-bit files that is a reduced-depth result, and its CLI output
  is smaller than the others for that reason. The check above uses its
  components at their coded depth, before the 8-bit step.
- `p0_05` and `p1_03` have components that use the 9/7 filter, so decoders
  that round differently differ by at most 1 sample value there.

## Files

| File | Size | What it is |
| ---- | ---- | ---------- |
| `p0_07` | 7.5 MiB | conformance, 2048 x 2048, 3 components, 12-bit signed, 5/3 lossless, 16 x 16 tiles, 8 layers |
| `p0_08` | 3.6 MiB | conformance, 513 x 3072, 3 components, 12-bit signed, 5/3 lossless, 30 layers |
| `p0_05` | 1.2 MiB | conformance, 1024 x 1024, 4 components (two sub-sampled), 8-bit, 5/3 and 9/7 components, 7 layers |
| `p1_03` | 1.3 MiB | conformance, 1024 x 1024, 4 components (two sub-sampled), 8-bit, 5/3 and 9/7 components, 10 layers |
| `file7.jp2` | 1.3 MiB | conformance JP2, 480 x 640, 3 components, 16-bit, color transform, needs sRGB conversion |
| GRIB2-shaped | 676 KiB | 1440 x 721, 1 component, 16-bit, 5/3 lossless, the shape of a GRIB2 grid |
| `regular_latlon` | 1 KiB | 16 x 31, 1 component, 16-bit |
| tiled 2048 | 195 KiB | 2048 x 2048, 1 component, 8-bit, 5/3 lossless, 8 x 8 tiles of 256 x 256 |
| HTJ2K files | 8 KiB to 8.5 MiB | ISO/IEC 15444-4 HTJ2K conformance codestreams; see below |

The HTJ2K files, from the small to the large. All are HT-only except the two
MIXED ones. They cover lossless and lossy, 4 to 12 bits, one to four
components, one to 16 x 16 tiles and one to 19 layers.

| File | Size | Image | Wavelet | Code-block set |
| ---- | ---- | ----- | ------- | -------------- |
| `ds0_ht_01_b11` | 8 KiB | 128 x 128, 1 comp, 8-bit | 5/3, lossless | HT |
| `hifi_ht1_02` | 30 KiB | 128 x 128, 3 comps, 12-bit | 9/7, lossy | HT |
| `ds1_ht_05_b11` | 290 KiB | 512 x 512, 3 comps, 8-bit, 15 x 15 tiles, 2 layers | 9/7, lossy | HT |
| `ds1_ht_04_b9` | 45 KiB | 1024 x 1024, 1 comp, 12-bit, 8 x 8 tiles | 9/7, lossy | HT |
| `ds0_hm_15_b8` | 17 KiB | 256 x 256, 1 comp, 4-bit, 2 x 2 tiles | 5/3, lossless | MIXED |
| `ds0_hm_06_b11` | 21 KiB | 513 x 129, 4 comps, 12-bit | 9/7, lossy | MIXED |
| `ds1_ht_02_b11` | 259 KiB | 640 x 480, 3 comps, 8-bit, 19 layers | 9/7, lossy | HT |
| `ds0_ht_05_b11` | 1.3 MiB | 1024 x 1024, 4 comps, 8-bit, 7 layers | 9/7, lossy | HT |
| `ds0_ht_07_b16` | 8.5 MiB | 2048 x 2048, 3 comps, 12-bit, 16 x 16 tiles, 8 layers | 5/3, lossless | HT |

One more HTJ2K file is generated, not a conformance file, so that OpenJPH has
a large file it can decode (it decodes one layer only). `run.py` makes it
each run from the tiled 2048 file, with the 8-bit gray image decoded to PGM
and compressed losslessly, in one layer, by OpenJPH 0.33.0:

```sh
opj_decompress -i tests/fixtures/bench/tiled_2048_gray.j2k -o gray.pgm
ojph_compress -i gray.pgm -o ht_gen_2048_gray.j2c -reversible true -num_decomps 5
```

Its oracle is OpenJPEG, which decodes it. The row is marked generated in the
tables.

Where each file lives is in `tests/fixtures/README.md` and the conformance
manifests; none of them is in the published crate.

## Method

- Every decoder is a release build. Each wall-time cell is the median of 7
  runs (9 for the incremental table), with
  the decoders interleaved: one run of every decoder on a file, then the next
  round. Wall time comes from the clock around the process; peak resident
  memory comes from `/usr/bin/time -f %M`. Instruction counts come from
  `perf stat -x, -e instructions:u`, run the same way (the median of 7, the
  start-up file subtracted).
- The command-line decoders write their output to a RAM-backed directory
  (`/dev/shm`), so file writes are a memory copy, not a disk write. OpenJPEG
  and Grok write PGX, one file per component. OpenJPH writes PGM, PPM or raw
  planar. The rust-j2k program writes PGX like OpenJPEG. The hayro-jpeg2000
  program writes the interleaved 8-bit bytes its API returns.
- The start-up of each command-line decoder is measured the same way, on an
  8 x 8 gray file (made with `opj_compress` for all but OpenJPH, and with
  `ojph_compress` for OpenJPH), in the same round, and subtracted. That
  removes process start-up, library loading and the cost of opening files, so
  what is left is the decode and writing the output.
- rust-j2k and hayro-jpeg2000 are timed twice: as a command-line program
  (comparable with the others) and in process. The in-process time is
  one decode after a warm-up decode, with the file already in memory. The peak
  memory is for the command-line run, so it includes the process and the file
  read.
- The decoders that can use several threads are timed on one thread and on
  all cores. OpenJPEG runs with no `-threads` option (one thread) and with
  `-threads ALL_CPUS`. Grok runs with `-H 1` and `-H 16`. The 16 is the
  number of logical CPUs, which is what `ALL_CPUS` means here, so both get
  the same count.
  rust-j2k, hayro-jpeg2000 and OpenJPH decode on one thread; they have no
  thread option.
- Each output is checked against the oracle first (see [Output
  check](#output-check)). A decoder with a wrong image gets no time.
- This crate decodes with default `DecodeOptions`, except that JP2 files ask
  for sRGB output, since `opj_decompress` and Grok convert to sRGB by default.
  A window or tile is a `DecodeOptions::region` of that kind.

## Machine

CPU: Intel Core i7-10700KF at 3.8 GHz, 8 cores and 16 threads, on Linux
6.14.0-35-generic. The CPU frequency governor was `powersave` (the
`intel_pstate` driver); it was not changed, and it affects absolute times.
The machine is shared, so other jobs ran. The one-minute load average was
3.34 before and 3.61 after the instruction-count table, 3.61 before and
5.46 after the wall-time tables, and 5.46 before and 5.64 after the
incremental table (read from `/proc/loadavg`). It was not under 1, as an
earlier measurement of this page needed; the instruction counts are the
measure that does not depend on it. Counts come from `perf` 6.8.12 (Ubuntu
package `linux-tools-6.8.0-155-generic`), with `kernel.perf_event_paranoid`
at 1.

## Decoders and builds

| Decoder | Version | Source | Build |
| ------- | ------- | ------ | ----- |
| rust-j2k | commit `d733b48` of `main` (`Cargo.toml` reads 0.5.0) | this repository | `cargo build --release`, rustc 1.100.1, default release profile |
| OpenJPEG | 2.5.0 (`opj_decompress`) | the Ubuntu 24.04 package, `2.5.0-2ubuntu0.5` | as the distribution built it |
| Grok | 20.4.25, commit `46ab34de` | tag `v20.4.25` of GrokImageCompression/grok, built from source | CMake, `Release` (`-O3 -DNDEBUG`), g++ 13.3, shared libraries, no sudo; LittleCMS bundled, the other libraries from the system |
| OpenJPH | 0.33.0, commit `345a8bcd` | tag `0.33.0` of aous72/OpenJPH, built from source | CMake, `Release` (`-O3 -DNDEBUG`), g++ 13.3 |
| hayro-jpeg2000 | 0.5.0 | crates.io | `cargo build --release`, features `std` and `simd`, rustc 1.100.1, as for rust-j2k |

## Reproduce

The programs and scripts are in `tools/perf/`. The directory is its own Cargo
package with its own lockfile, outside the crate, so the crate gains no
dependency and the published package does not include it.

Build Grok and OpenJPH from source, with no root access:

```sh
git clone --depth 1 --branch v20.4.25 https://github.com/GrokImageCompression/grok
git -C grok submodule update --init --depth 1 \
  src/include/CLI11 src/lib/core/highway src/include/spdlog src/include/taskflow
cmake -S grok -B grok-build -G Ninja -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_INSTALL_PREFIX="$HOME/.local/opt/grok-20.4.25" \
  -DCMAKE_INSTALL_RPATH="$HOME/.local/opt/grok-20.4.25/lib" \
  -DBUILD_SHARED_LIBS=ON -DGRK_BUILD_CORE_EXAMPLES=OFF \
  -DGRK_BUILD_CORE_SWIG_BINDINGS=OFF -DBUILD_TESTING=OFF \
  -DGRK_BUILD_JPEG=OFF -DGRK_BUILD_LIBPNG=OFF -DGRK_BUILD_LIBTIFF=OFF
nice -n 19 ninja -C grok-build -j2 install

git clone --depth 1 --branch 0.33.0 https://github.com/aous72/OpenJPH
cmake -S OpenJPH -B ojph-build -G Ninja -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_INSTALL_PREFIX="$HOME/.local/opt/openjph-0.33.0" \
  -DCMAKE_INSTALL_RPATH="$HOME/.local/opt/openjph-0.33.0/lib" -DOJPH_BUILD_TESTS=OFF
nice -n 19 ninja -C ojph-build -j2 install
```

Build the comparison program, which holds the rust-j2k and hayro-jpeg2000
decoders, and run the check and the measurements. The script needs `python3`
with `numpy`, GNU `time` at `/usr/bin/time`, and `opj_decompress` and
`opj_compress` 2.5.0 on `PATH`. The tool variables below point at the prefixes the build commands above install to.

```sh
cd tools/perf
cargo build --release
export PERF_DECODE=$PWD/target/release/perf-decode
export GROK=$HOME/.local/opt/grok-20.4.25/bin/grk_decompress
export OJPH=$HOME/.local/opt/openjph-0.33.0/bin/ojph_expand
export OJPH_COMPRESS=$HOME/.local/opt/openjph-0.33.0/bin/ojph_compress
python3 run.py check                  # the output check
python3 run.py instructions --runs 7  # the instruction-count tables
python3 run.py time --runs 7          # the speed and memory tables
python3 run.py incremental --runs 9   # the incremental table
```

The instruction counts need the `perf` tool and a kernel that lets a normal
user read the counter. Install `linux-tools-generic` (or the
`linux-tools-$(uname -r)` package for your kernel) and, as root, set the
sysctl once per boot:

```sh
sudo sysctl -w kernel.perf_event_paranoid=1
```

`run.py instructions` runs `perf stat -x, -e instructions:u` for each cell and
takes `perf` from `PATH`. If the distribution's `perf` wrapper has no build for
the running kernel (it exits with a message about the kernel version), call the
real binary by its path, with `--perf PATH` or the `PERF_STAT` variable, for
example `PERF_STAT=/usr/lib/linux-tools/6.8.0-155-generic/perf`. This page was
measured that way. The command for one cell, by hand, is:

```sh
perf stat -x, -e instructions:u -- opj_decompress -quiet -i FILE -o /dev/shm/out.pgx
```

`run.py time`, `run.py check` and `run.py instructions` take `--only SUBSTRING` to run the files whose
name contains it. `perf-decode` also runs by hand, for example
`perf-decode rust-j2k FILE --iters 10` for in-process times, and
`perf-decode hayro FILE --out PREFIX` to write the components. Its header
comment lists every flag.
