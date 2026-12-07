---
name: Bug report
about: A codestream that fails to decode, a wrong sample value, or a wrong error
title: "[bug] "
labels: bug
---

<!--
Panic, hang, or memory use past the limits on any input at the default limits?
Do not file it here. Report it privately: open the repository's Security tab and
choose "Report a vulnerability" (see SECURITY.md).
-->

## What happened

<!-- One sentence: what did you expect, and what did you see instead? -->

## The input

<!--
The single most useful thing for a decoder bug is the input itself. If you can
share it (a `.j2k` or `.jp2` file, or the extracted GRIB2 section 7 data),
please attach it or link to a public source. Otherwise, describe it:
-->

- Wavelet: <!-- 5/3 reversible (lossless) / 9/7 irreversible (lossy) / unknown -->
- Source: <!-- e.g. eccodes grid_jpeg, OpenJPEG re-encode, a GRIB2 product -->
- Geometry / depth if known: <!-- e.g. 512x256, 16-bit unsigned -->
- Approximate size:

## Error or wrong output

<!--
- For a decode failure: the `Error` variant and its message, such as
  `Codestream`, `Incomplete`, `Unsupported` or `Limit`. If `error.is_strict_only()`
  is true, say whether `with_strict(false)` decodes it. For `Error::Limit`, give
  the limit it names and whether raising it (`LimitDetail::retry_with`) helped.
- For a wrong value: the expected and actual samples, and how you got the
  expected ones (for example opj_decompress or eccodes output).
- For a partial decode: the `ReportEntry` values in `image.report`.
-->

## Steps to reproduce

<!--
Which entry point? `decode`, `decode_with` (with which `DecodeOptions`, such as
strict off, a region, or a raised `SampleLimit`), or `IncrementalDecoder`
(the `feed` sizes, and whether it failed in `refine`, `header` or `finish`).
-->

```rust
let bytes = std::fs::read("…")?;
let image = rust_j2k::decode(&bytes)?;
```

## Environment

- rust-j2k version:
- Rust version: <!-- rustc --version -->
- OS + arch:
