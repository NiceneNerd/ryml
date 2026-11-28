#!/usr/bin/env python3
"""Record a C++ oracle baseline for the parse-events corpus.

Usage: python3 fixtures/parse-cases/record.py [path-to-oracle-cpp] [mode]

`mode` is `events` (default), `tree-dump`, `emit-canon`, or `resolve-canon`.
Reads manifest.txt and writes the corresponding baseline with one block per
case. Emission records default YAML and JSON output, including required sizes.
Resolution uses the default options (flags 65, size multiplier 50).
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
    if mode not in ("events", "tree-dump", "emit-canon", "resolve-canon"):
        print(f"unknown mode: {mode}", file=sys.stderr)
        return 2
    out_name = {
        "events": "baseline.txt",
        "tree-dump": "tree-baseline.txt",
        "emit-canon": "emit-baseline.txt",
        "resolve-canon": "resolve-baseline.txt",
    }[mode]
    with open(os.path.join(HERE, "manifest.txt"), "r", encoding="ascii") as f:
        lines = [l.rstrip("\n") for l in f if l.strip()]
    out_path = os.path.join(HERE, out_name)
    with open(out_path, "w", encoding="ascii") as out:
        for line in lines:
            name, hexyaml = line.split(" ", 1)
            out.write(f"case {name} {hexyaml}\n")
            if mode == "emit-canon":
                for output in ("yaml", "json"):
                    res = subprocess.run(
                        [oracle, mode, "yaml", output, "root", "5", "80", "64", hexyaml],
                        capture_output=True, text=True, check=True)
                    out.write(f"{output} {res.stdout}")
            else:
                args = [oracle, mode]
                if mode == "resolve-canon":
                    args.extend(["65", "50"])
                args.append(hexyaml)
                res = subprocess.run(args, capture_output=True, text=True, check=True)
                out.write(res.stdout)
    print(f"wrote {out_path}: {len(lines)} cases")
    return 0


if __name__ == "__main__":
    sys.exit(main())
