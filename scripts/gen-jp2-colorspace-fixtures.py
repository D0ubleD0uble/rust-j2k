#!/usr/bin/env python3
"""Generate the CMYK and CIELab JP2 fixtures in tests/fixtures/srgb/ and their
OpenJPEG oracles.

`opj_compress` writes no CMYK or CIELab `colr` box, so each fixture is a
lossless codestream that `opj_compress` codes from synthetic planes (`-mct 0`,
so the planes are coded as given), wrapped here in hand-built JP2 boxes with
the `colr` under test (the box helpers of scripts/gen-jp2-fixtures.py).

- `cmyk_8bit`: a 32x24 image of four 8-bit channels, `colr` `EnumCS` 12
  (CMYK), no `cdef`.
- `cmyk_12bit_alpha`: a 24x16 image of five 12-bit channels, `colr`
  `EnumCS` 12 and a `cdef` of colors 1 to 4 then an opacity channel for the
  whole image, which stays as coded after R, G and B.
- `cmyk_mixed_sampling`: a 16x12 image of four 8-bit channels whose K
  is sub-sampled 2x2, `colr` `EnumCS` 12. `color_cmyk_to_rgb` prints "CAN NOT
  CONVERT" and `opj_decompress -force-rgb` fails, which the script checks, so
  it has no snapshot: sRGB output refuses it.
- `lab_8bit`: a 48x32 image of three 8-bit channels, `colr` `EnumCS` 14
  with no range or offset fields (7 bytes), so the defaults apply.
- `lab_12bit_explicit`: a 40x24 image of three 12-bit channels, `colr`
  `EnumCS` 14 with all seven fields (35 bytes): ranges and offsets other than
  the defaults, and the D50 illuminant.

Each `<name>.jp2` comes with `<name>.srgb.json`: `opj_decompress` on the
`.jp2`, which converts CMYK with `color_cmyk_to_rgb` (8-bit R, G, B) and
CIELab with `color_cielab_to_rgb` through LittleCMS (16-bit R, G, B). The
tolerance in each snapshot is the measured one: the decoder matches both
exactly.

The samples are a fixed pseudo-random sequence with every channel's minimum
and maximum in the first pixels, so the extremes of each conversion are
covered.

Usage: python3 scripts/gen-jp2-colorspace-fixtures.py
Requires `opj_compress` and `opj_decompress` on PATH, OpenJPEG 2.5.0 linked
against LittleCMS 2.14 (the CIELab conversion is compiled only with LittleCMS).
"""

# Scripts that import oracle_tools cannot run under `python3 -I`.
from __future__ import annotations

import importlib.util
import json
import struct
import sys
import tempfile
from pathlib import Path

from oracle_tools import OPENJPEG_VERSION, LCMS_VERSION, require_lcms, require_openjpeg

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "tests" / "fixtures" / "srgb"
SCRIPT = f"scripts/{Path(__file__).name}"

_spec = importlib.util.spec_from_file_location("gen_jp2", ROOT / "scripts" / "gen-jp2-fixtures.py")
gen = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(gen)

D50 = 0x00443530


def colr_enum(value: int, fields: tuple[int, ...] = ()) -> bytes:
    return gen.box(b"colr", bytes([1, 0, 0]) + struct.pack(">I", value) + b"".join(
        struct.pack(">I", f) for f in fields))


def planes(width: int, height: int, components: int, depth: int, seed: int) -> list[list[int]]:
    """Pseudo-random planes; pixel 0 is all zeros and pixel 1 all maxima, and
    pixels 2 to 2 + components each hold one channel at its maximum."""
    top = (1 << depth) - 1
    out = [[0] * (width * height) for _ in range(components)]
    for i in range(width * height):
        for c in range(components):
            seed = (seed * 1103515245 + 12345) & 0x7FFFFFFF
            out[c][i] = (seed >> 7) % (top + 1)
    for c in range(components):
        out[c][0] = 0
        out[c][1] = top
        for k in range(components):
            out[c][2 + k] = top if k == c else 0
    return out


def codestream(tmp: Path, width: int, height: int, values: list[list[int]], depth: int) -> tuple[bytes, str]:
    """Code `values` losslessly with opj_compress and check the round trip."""
    fmt = ">H" if depth > 8 else ">B"
    (tmp / "in.raw").write_bytes(b"".join(struct.pack(fmt, v) for plane in values for v in plane))
    flags = ["-F", f"{width},{height},{len(values)},{depth},u", "-mct", "0", "-n", "3"]
    gen.run("opj_compress", "-i", str(tmp / "in.raw"), "-o", str(tmp / "in.j2k"), *flags)
    data = (tmp / "in.j2k").read_bytes()
    decoded, _ = gen.opj_decode(data, ".j2k", verified=True)
    if [c["samples"] for c in decoded] != values:
        sys.exit("the planes did not round-trip losslessly")
    return data, "opj_compress -i in.raw -o in.j2k " + " ".join(flags)


def fixture(name: str, width: int, height: int, components: int, depth: int, colr: bytes,
            children: list[bytes], seed: int, colr_note: str, out_note: str) -> None:
    with tempfile.TemporaryDirectory() as tmp:
        values = planes(width, height, components, depth, seed)
        code, command = codestream(Path(tmp), width, height, values, depth)
    geometry = {"width": width, "height": height, "components": components, "depth": depth,
                "signed": False}
    data = gen.jp2(code, geometry, children, colr=colr)
    converted, log = gen.opj_decode(data, ".jp2")
    if "ERROR" in log:
        sys.exit(f"{name}: opj_decompress failed:\n{log}")
    (OUT / f"{name}.jp2").write_bytes(data)
    snapshot = {
        "image": {"width": width, "height": height},
        "tolerance": {"mode": "exact"},
        "components": converted,
        "provenance": {
            "source": f"{name}.jp2: synthetic planes coded with `{command}`, wrapped by {SCRIPT} "
            f"with {colr_note}",
            "oracle_command": f"opj_decompress -i {name}.jp2 -o out.pgx",
            "notes": f"OpenJPEG {OPENJPEG_VERSION} with LittleCMS {LCMS_VERSION}: {out_note}",
        },
    }
    (OUT / f"{name}.srgb.json").write_text(json.dumps(snapshot, indent=2) + "\n")
    print(f"wrote {name}.jp2 + {name}.srgb.json ({len(converted)} channels)")


def mixed_sampling_fixture() -> None:
    name, width, height = "cmyk_mixed_sampling", 16, 12
    sizes = [(width, height)] * 3 + [(width // 2, height // 2)]
    seed, raw = 55, bytearray()
    for w, h in sizes:
        for _ in range(w * h):
            seed = (seed * 1103515245 + 12345) & 0x7FFFFFFF
            raw.append(seed >> 23)
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        (tmp / "in.raw").write_bytes(bytes(raw))
        flags = ["-F", f"{width},{height},4,8,u@1x1:1x1:1x1:2x2", "-mct", "0", "-n", "2"]
        gen.run("opj_compress", "-i", str(tmp / "in.raw"), "-o", str(tmp / "in.j2k"), *flags)
        code = (tmp / "in.j2k").read_bytes()
        geometry = {"width": width, "height": height, "components": 4, "depth": 8,
                    "signed": False}
        data = gen.jp2(code, geometry, [], colr=colr_enum(12))
        (tmp / "in.jp2").write_bytes(data)
        result = gen.subprocess.run(
            ["opj_decompress", "-i", str(tmp / "in.jp2"), "-o", str(tmp / "out.png"), "-force-rgb"],
            capture_output=True, text=True)
        if result.returncode == 0 or "CAN NOT CONVERT" not in result.stderr:
            sys.exit(f"{name}: expected opj_decompress -force-rgb to fail:\n{result.stderr}")
    (OUT / f"{name}.jp2").write_bytes(data)
    print(f"wrote {name}.jp2 (opj_decompress -force-rgb: CAN NOT CONVERT)")


def main() -> None:
    OUT.mkdir(exist_ok=True)
    require_openjpeg("opj_compress", "opj_decompress")
    require_lcms()
    fixture("cmyk_8bit", 32, 24, 4, 8, colr_enum(12), [], 11,
            "a CMYK colr (EnumCS 12)",
            "color_cmyk_to_rgb, three 8-bit planes R, G, B")
    mixed_sampling_fixture()
    fixture("cmyk_12bit_alpha", 24, 16, 5, 12, colr_enum(12),
            [gen.cdef([(0, 0, 1), (1, 0, 2), (2, 0, 3), (3, 0, 4), (4, 1, 0)])], 22,
            "a CMYK colr (EnumCS 12) and a cdef of colors 1 to 4 and an opacity channel",
            "color_cmyk_to_rgb, three 8-bit planes R, G, B, then the 12-bit opacity "
            "channel as coded")
    fixture("lab_8bit", 48, 32, 3, 8, colr_enum(14), [], 33,
            "a CIELab colr (EnumCS 14) of 7 bytes, so the default ranges and offsets",
            "color_cielab_to_rgb, three 16-bit planes R, G, B")
    fixture("lab_12bit_explicit", 40, 24, 3, 12,
            colr_enum(14, (90, 100, 200, 1800, 230, 2100, D50)), [], 44,
            "a CIELab colr (EnumCS 14) of 35 bytes: RL 90, OL 100, Ra 200, Oa 1800, "
            "Rb 230, Ob 2100, IL D50",
            "color_cielab_to_rgb with the colr's ranges and offsets, three 16-bit planes "
            "R, G, B")


if __name__ == "__main__":
    main()
