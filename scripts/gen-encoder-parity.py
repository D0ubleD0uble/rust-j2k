#!/usr/bin/env python3
"""Write tests/fixtures/encode/parity.json, gate part 3 of the encoder.

For every parity case of the sweep (`parity_cases` in
tests/support/encode_sweep.rs): `opj_compress` encodes the input at the same
settings, with the `-r` ratio that asks it for the bytes the case targets, and
`opj_decompress` decodes it once per quality layer (`-l 1` to `-l L`). The row
records OpenJPEG's arguments, its codestream size, and per layer the PSNR,
MSE and PAE against the source. Where this encoder encodes the case, the row
records the same for its output, with its SHA-256.

Each input first goes through `opj_compress` with no options and back through
`opj_decompress`, and must come back exactly: that checks the raw file and
the PGX reader on every input before any figure is taken.

Usage: python3 scripts/gen-encoder-parity.py [--keep DIR]

Needs OpenJPEG 2.5.0 (`opj_compress`, `opj_decompress`) and cargo.
"""

from __future__ import annotations

import argparse
import hashlib
import sys
import tempfile
from pathlib import Path

from encoder_harness import dump, errors, opj_decode, plane_hash, psnr, read_pgx, run, write_snapshot
from oracle_tools import require_openjpeg

COMMAND = "python3 scripts/gen-encoder-parity.py"


def measure(codestream: Path, layers: int, source: list[list[int]], depth: int,
            work: Path) -> dict:
    """Size and per-layer PSNR, MSE and PAE of one codestream."""
    figures = {"bytes": codestream.stat().st_size, "psnr": [], "mse": [], "pae": []}
    for layer in range(1, layers + 1):
        planes = opj_decode(codestream, work / "decode", layer if layers > 1 else None)
        mse, pae = errors(source, [samples for _, samples in planes])
        figures["psnr"].append(psnr(mse, depth))
        figures["mse"].append(round(mse, 6))
        figures["pae"].append(pae)
    return figures


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--keep", type=Path, help="dump into DIR and keep it")
    args = parser.parse_args()
    version = require_openjpeg("opj_compress", "opj_decompress")

    with tempfile.TemporaryDirectory() as tmp:
        work = args.keep or Path(tmp)
        work.mkdir(parents=True, exist_ok=True)
        cases = dump("encode_parity", "dump_parity_cases", work)
        rows = []
        checked: dict[str, list[list[int]]] = {}
        for i, case in enumerate(cases):
            if case["raw"] is None:
                sys.exit(f"{case['case']}: no raw input; parity cases must be parity_eligible")
            raw = work / case["raw"]
            depth = case["components"][0]["depth"]
            source = checked.get(case["input"])
            if source is None:
                source = [read_pgx(work / c["pgx"])[1] for c in case["components"]]
                for c, samples in zip(case["components"], source):
                    if plane_hash(samples) != c["plane_sha256"]:
                        sys.exit(f"{case['input']}: the PGX does not match the dump's hash")
                lossless = work / "lossless.j2k"
                run(["opj_compress", "-i", str(raw), "-F", case["raw_format"], "-o",
                     str(lossless)], f"{case['input']}: lossless check")
                back = opj_decode(lossless, work / "decode")
                if [plane_hash(s) for _, s in back] != [c["plane_sha256"] for c in case["components"]]:
                    sys.exit(f"{case['input']}: opj_compress did not read the raw input exactly")
                checked = {case["input"]: source}
            layers = len(case["target_bytes"])
            out = work / "opj.j2k"
            run(["opj_compress", "-i", str(raw), "-F", case["raw_format"], "-o", str(out)]
                + case["opj_args"], case["case"])
            opj = {"args": case["opj_args"], **measure(out, layers, source, depth, work)}
            ours = None
            if case["ours"] is not None:
                path = work / case["ours"]
                ours = {"sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
                        **measure(path, layers, source, depth, work)}
            rows.append({"case": case["case"], "target_bytes": case["target_bytes"],
                         "opj": opj, "ours": ours})
            print(f"[{i + 1}/{len(cases)}] {case['case']}: {opj['bytes']} bytes, "
                  f"PSNR {opj['psnr']}", file=sys.stderr)
        path = write_snapshot("parity.json", version, COMMAND, rows)
        print(f"wrote {len(rows)} rows to {path}", file=sys.stderr)


if __name__ == "__main__":
    main()
