#!/usr/bin/env python3
"""Shared pieces of the encoder snapshot scripts.

`gen-encoder-parity.py` and `gen-encoder-crossdecode.py` both get their cases
from the Rust sweep (`tests/support/encode_sweep.rs`), never from a list of
their own: each runs an ignored dump test of the encoder harness, which
writes every input as PGX (and as OpenJPEG raw where `opj_compress` reads it
exactly), this encoder's output for each case it encodes, and a
`manifest.json`. The scripts then run the OpenJPEG tools on those files.

Standard library only. A developer tool: never run by `cargo test`.
"""

# Scripts that import this module cannot run under `python3 -I`: isolated mode
# leaves the script's own directory off sys.path.
from __future__ import annotations

import hashlib
import json
import math
import os
import struct
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
SNAPSHOTS = REPO / "tests" / "fixtures" / "encode"


def dump(test: str, name: str, out: Path) -> list[dict]:
    """Run the ignored dump test `name` of `tests/<test>.rs` into `out` and
    return the manifest's cases."""
    env = dict(os.environ, RUST_J2K_ENCODE_DUMP=str(out))
    cmd = ["cargo", "test", "--quiet", "--features", "encode", "--test", test, "--",
           "--ignored", "--exact", name]
    result = subprocess.run(cmd, cwd=REPO, env=env, stdin=subprocess.DEVNULL)
    if result.returncode != 0:
        sys.exit(f"{' '.join(cmd)} failed")
    with open(out / "manifest.json", encoding="utf-8") as f:
        return json.load(f)["cases"]


def read_pgx(path: Path) -> tuple[dict, list[int]]:
    """A PGX file as `opj_decompress` writes it, and as the dump writes it:
    `PG ML <+|-> <depth> <w> <h>`, then 1, 2 or 4 big-endian bytes a sample
    by depth (4 from 17 bits), sign-extended from the storage width."""
    data = path.read_bytes()
    newline = data.index(b"\n")
    tokens = data[:newline].split()
    if tokens[:2] != [b"PG", b"ML"] or len(tokens) != 6:
        raise ValueError(f"{path}: unexpected PGX header {tokens!r}")
    signed = tokens[2] == b"-"
    depth, width, height = (int(t) for t in tokens[3:])
    size = 1 if depth <= 8 else 2 if depth <= 16 else 4
    code = {1: "b", 2: "h", 4: "i"}[size]
    if not signed:
        code = code.upper()
    count = width * height
    body = data[newline + 1:newline + 1 + count * size]
    if len(body) != count * size:
        raise ValueError(f"{path}: truncated")
    samples = list(struct.unpack(f">{count}{code}", body))
    if not signed and size == 4:
        samples = [s if s < 1 << 31 else s - (1 << 32) for s in samples]
    return {"width": width, "height": height, "depth": depth, "signed": signed}, samples


def plane_hash(samples: list[int]) -> str:
    """`plane_hash` of `tests/support/mod.rs`: SHA-256 of each sample as a
    4-byte big-endian signed integer, in raster order."""
    return hashlib.sha256(struct.pack(f">{len(samples)}i", *samples)).hexdigest()


def run(cmd: list[str], what: str) -> str:
    """Run an OpenJPEG tool; exit on a failure or on anything it reports as a
    warning or an error. Returns its stdout."""
    result = subprocess.run(cmd, capture_output=True, stdin=subprocess.DEVNULL, timeout=600)
    text = (result.stdout + result.stderr).decode("utf-8", errors="replace")
    if result.returncode != 0 or "[WARNING]" in text or "[ERROR]" in text:
        sys.exit(f"{what}: `{' '.join(cmd)}` exited {result.returncode}:\n{text}")
    return text


def opj_decode(codestream: Path, out_dir: Path, layers: int | None = None) -> list[tuple[dict, list[int]]]:
    """Decode with `opj_decompress` to one PGX per component, optionally
    keeping only the first `layers` quality layers."""
    out_dir.mkdir(parents=True, exist_ok=True)
    for old in out_dir.glob("d_*.pgx"):
        old.unlink()
    cmd = ["opj_decompress", "-i", str(codestream), "-o", str(out_dir / "d.pgx")]
    if layers is not None:
        cmd += ["-l", str(layers)]
    run(cmd, f"decode {codestream.name}")
    planes = []
    k = 0
    while (out_dir / f"d_{k}.pgx").exists():
        planes.append(read_pgx(out_dir / f"d_{k}.pgx"))
        k += 1
    if not planes:
        sys.exit(f"opj_decompress wrote no PGX for {codestream}")
    return planes


def errors(source: list[list[int]], decoded: list[list[int]]) -> tuple[float, int]:
    """The mean squared error over every sample of every component, and the
    peak absolute error."""
    if len(source) != len(decoded) or any(len(a) != len(b) for a, b in zip(source, decoded)):
        raise ValueError("the decode's geometry differs from the source")
    total = 0
    peak = 0
    count = 0
    for a, b in zip(source, decoded):
        for x, y in zip(a, b):
            d = x - y
            total += d * d
            if abs(d) > peak:
                peak = abs(d)
        count += len(a)
    return total / count, peak


def psnr(mse: float, depth: int) -> float | None:
    """PSNR in dB against the peak `2^depth - 1`; None for an exact decode."""
    if mse == 0:
        return None
    peak = (1 << depth) - 1
    return round(10 * math.log10(peak * peak / mse), 4)


def write_snapshot(name: str, version: str, command: str, rows: list[dict]) -> Path:
    """Write `tests/fixtures/encode/<name>`, one row a line, so a rerun
    diffs by case."""
    SNAPSHOTS.mkdir(parents=True, exist_ok=True)
    path = SNAPSHOTS / name
    lines = [json.dumps(row, separators=(",", ":")) for row in rows]
    body = ",\n    ".join(lines)
    text = (f'{{\n  "openjpeg": {json.dumps(version)},\n  "command": {json.dumps(command)},\n'
            f'  "rows": [\n    {body}\n  ]\n}}\n')
    if not rows:
        text = (f'{{\n  "openjpeg": {json.dumps(version)},\n  "command": {json.dumps(command)},\n'
                f'  "rows": []\n}}\n')
    path.write_text(text, encoding="utf-8")
    return path
