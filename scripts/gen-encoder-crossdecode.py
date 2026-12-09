#!/usr/bin/env python3
"""Write tests/fixtures/encode/crossdecode.json, gate part 2 of the encoder.

For every round-trip case of the sweep (`roundtrip_cases` in
tests/support/encode_sweep.rs) that this encoder encodes, `opj_decompress`
decodes our codestream, with no warning or error allowed. The row records the
SHA-256 of our codestream, `plane_hash` of each component OpenJPEG decoded,
and OpenJPEG's peak absolute error against the source. A case the encoder
does not encode yet gets a row with `"ours": null`, so the snapshot names
every case.

Usage: python3 scripts/gen-encoder-crossdecode.py [--keep DIR]

Needs OpenJPEG 2.5.0 (`opj_decompress`) and cargo.
"""

from __future__ import annotations

import argparse
import hashlib
import sys
import tempfile
from pathlib import Path

from encoder_harness import dump, errors, opj_decode, plane_hash, read_pgx, write_snapshot
from oracle_tools import require_openjpeg

COMMAND = "python3 scripts/gen-encoder-crossdecode.py"


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--keep", type=Path, help="dump into DIR and keep it")
    args = parser.parse_args()
    version = require_openjpeg("opj_decompress")

    with tempfile.TemporaryDirectory() as tmp:
        work = args.keep or Path(tmp)
        work.mkdir(parents=True, exist_ok=True)
        cases = dump("encode_crossdecode", "dump_crossdecode_cases", work)
        rows = []
        for case in cases:
            ours = None
            if case["ours"] is not None:
                path = work / case["ours"]
                planes = opj_decode(path, work / "decode")
                source = [read_pgx(work / c["pgx"])[1] for c in case["components"]]
                decoded = [samples for _, samples in planes]
                try:
                    _, pae = errors(source, decoded)
                except ValueError as e:
                    sys.exit(f"{case['case']}: {e}")
                ours = {"sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
                        "opj_planes": [plane_hash(s) for s in decoded],
                        "opj_pae": pae}
            rows.append({"case": case["case"], "ours": ours})
        path = write_snapshot("crossdecode.json", version, COMMAND, rows)
        encoded = sum(row["ours"] is not None for row in rows)
        print(f"wrote {len(rows)} rows ({encoded} encoded) to {path}", file=sys.stderr)


if __name__ == "__main__":
    main()
