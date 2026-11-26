#!/usr/bin/env python3
"""Record a C++ oracle baseline for the parse-events corpus.

Usage: python3 fixtures/parse-cases/record.py [path-to-oracle-cpp] [mode]

`mode` is `events` (default) or `tree-dump`. Reads manifest.txt, runs
`oracle-cpp <mode> <hex>` per case, and writes baseline.txt (events) or
tree-baseline.txt (tree-dump) with one block per case:

    case <name> <hex>
    <oracle output lines>

Deterministic: the oracle output is a pure function of the subject bytes.
"""
import os
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))


def main():
    oracle = sys.argv[1] if len(sys.argv) > 1 else os.path.join(
        HERE, "..", "..", "build-oracle", "oracle-cpp")
    oracle = os.path.abspath(oracle)
    if not os.path.isfile(oracle):
        print(f"oracle binary not found: {oracle}", file=sys.stderr)
        return 2
    mode = sys.argv[2] if len(sys.argv) > 2 else "events"
    if mode not in ("events", "tree-dump"):
        print(f"unknown mode: {mode}", file=sys.stderr)
        return 2
    out_name = "baseline.txt" if mode == "events" else "tree-baseline.txt"
    with open(os.path.join(HERE, "manifest.txt"), "r", encoding="ascii") as f:
        lines = [l.rstrip("\n") for l in f if l.strip()]
    out_path = os.path.join(HERE, out_name)
    with open(out_path, "w", encoding="ascii") as out:
        for line in lines:
            name, hexyaml = line.split(" ", 1)
            res = subprocess.run([oracle, mode, hexyaml],
                                 capture_output=True, text=True, check=True)
            out.write(f"case {name} {hexyaml}\n")
            out.write(res.stdout)
    print(f"wrote {out_path}: {len(lines)} cases")
    return 0


if __name__ == "__main__":
    sys.exit(main())
