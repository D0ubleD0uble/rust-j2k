# Examples

Run each one from the repository root with `cargo run --example <name>`. The
commands use fixtures from `tests/fixtures/`.

`decode` decodes a file and writes a PGM (one channel) or PPM (three
channels):

```sh
cargo run --example decode -- tests/fixtures/multicomponent_lossless.j2k out.ppm
```

`info` prints a file's header: size, components, tile grid, resolution levels,
quality layers, and the JP2 metadata:

```sh
cargo run --example info -- tests/fixtures/jp2_metadata_boxes.jp2
```

`thumbnail` decodes at a smaller size, and optionally only a window, with
`with_resolution_reduction` and `with_region`. The first command drops 2
levels (a quarter of each side), the second drops 1 level of a window:

```sh
cargo run --example thumbnail -- \
    tests/fixtures/precincts_varied_sizes_lossless.j2k 2 thumb.ppm
cargo run --example thumbnail -- \
    tests/fixtures/precincts_varied_sizes_lossless.j2k 1 16 8 112 88 part.ppm
```

`stream` feeds a file to `IncrementalDecoder` in chunks and prints each
refine as the bytes arrive:

```sh
cargo run --example stream -- tests/fixtures/layers/lrcp.j2k 100
```

`untrusted` decodes a file from a source you don't trust. It uses the
default limits, prints the details of a limit refusal, and retries past it
only with `--allow-raise`, by a factor of at most 4. A cut-short file is
decoded again with `strict` off. The example then prints what is missing
and exits with status 2:

```sh
cargo run --example untrusted -- \
    tests/fixtures/psot0/single_psot0_no_eoc_trunc100.j2k
```

```sh
cargo run --example untrusted -- --allow-raise \
    tests/fixtures/tier1_work_bound/t1bomb_1024_64_88.j2k
```

`grib2` decodes the codestream from a GRIB2 message's section 7 and scales it
with R, E and D from section 5, Y = (R + X × 2^E) / 10^D. It prints the
smallest and largest value and the first few:

```sh
cargo run --example grib2 -- \
    tests/fixtures/jpeg2000_regular_latlon.j2k 270.466796875 -10 0
```

The `common/` files are helpers, not examples:

- `common/pnm.rs` is the PGM and PPM writer the examples share.
- `common/say.rs` holds `say!` and `say_err!`, which print without
  panicking when the output is piped to a command that exits early, such
  as `head`.
- `common/capped.rs` caps how many report entries `untrusted` prints, as a
  hostile file can carry many.

An example you copy needs the `common/` files it includes.
