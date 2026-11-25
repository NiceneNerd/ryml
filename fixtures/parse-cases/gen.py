#!/usr/bin/env python3
"""Generate the Phase 2 parser-differential corpus: fixtures/parse-cases/manifest.txt.

Sources:
  1. ENGINE_TEST* cases extracted from the pinned C++ submodule's
     ext/rapidyaml/test/test_engine_*.cpp files. The first quoted-string
     argument of each macro invocation is the YAML subject (the test-suite
     convention: name, then yaml, then expected events). C string literal
     concatenation and C escape sequences are decoded.
  2. A deterministic seeded set of synthetic subjects (LCG) built from
     YAML-relevant tokens, to cover shapes the hand-written cases miss.

Output lines: `<name> <hex-yaml>`. Deterministic: same inputs -> same file.
"""
import os
import re
import sys

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
SUB = os.path.join(REPO, "ext", "rapidyaml", "test")

MACRO_RE = re.compile(r"\b(ENGINE_TEST[A-Z_]*?)\s*\(", re.M)


def decode_c_string_literals(text):
    """Decode a run of adjacent C string literals into bytes."""
    out = bytearray()
    i = 0
    n = len(text)
    while i < n:
        # skip whitespace between concatenated literals
        while i < n and text[i] in " \t\r\n":
            i += 1
        if i >= n or text[i] != '"':
            break
        i += 1
        while i < n and text[i] != '"':
            c = text[i]
            if c == "\\":
                i += 1
                e = text[i]
                simple = {'"': 0x22, "\\": 0x5C, "n": 0x0A, "t": 0x09, "r": 0x0D,
                          "0": 0x00, "a": 0x07, "b": 0x08, "f": 0x0C, "v": 0x0B,
                          "?": 0x3F, "'": 0x27}
                if e in simple:
                    out.append(simple[e])
                    i += 1
                elif e == "x":
                    i += 1
                    h = ""
                    while i < n and text[i] in "0123456789abcdefABCDEF" and len(h) < 2:
                        h += text[i]
                        i += 1
                    out.append(int(h, 16) & 0xFF)
                elif e in "01234567":
                    o = ""
                    while i < n and text[i] in "01234567" and len(o) < 3:
                        o += text[i]
                        i += 1
                    out.append(int(o, 8) & 0xFF)
                else:
                    out.append(ord(e) & 0xFF)
                    i += 1
            else:
                out.append(ord(c) & 0xFF if ord(c) < 256 else 0x3F)
                i += 1
        i += 1  # closing quote
    return bytes(out)


def extract_call(text, open_paren):
    """Return the balanced-paren argument text starting at open_paren."""
    depth = 0
    i = open_paren
    n = len(text)
    while i < n:
        c = text[i]
        if c == '"':
            i += 1
            while i < n and text[i] != '"':
                if text[i] == "\\":
                    i += 1
                i += 1
        elif c == "'":
            i += 1
            while i < n and text[i] != "'":
                if text[i] == "\\":
                    i += 1
                i += 1
        elif c == "(":
            depth += 1
        elif c == ")":
            depth -= 1
            if depth == 0:
                return text[open_paren + 1:i]
        i += 1
    return None


def split_top_args(argtext):
    """Split a macro argument list at top-level commas (respecting strings)."""
    args = []
    depth = 0
    cur = []
    i = 0
    n = len(argtext)
    while i < n:
        c = argtext[i]
        if c == '"':
            j = i + 1
            while j < n and argtext[j] != '"':
                if argtext[j] == "\\":
                    j += 1
                j += 1
            cur.append(argtext[i:j + 1])
            i = j + 1
            continue
        if c in "([{":
            depth += 1
        elif c in ")]}":
            depth -= 1
        if c == "," and depth == 0:
            args.append("".join(cur))
            cur = []
        else:
            cur.append(c)
        i += 1
    if cur:
        args.append("".join(cur))
    return args


def first_string_arg(argtext):
    """Decode the first run of quoted string literals in argtext."""
    m = re.search(r'"', argtext)
    if not m:
        return None
    # find the end of the concatenated literal run
    return decode_c_string_literals(argtext[m.start():])


def extract_engine_cases():
    cases = []  # (name, yaml_bytes)
    for fname in sorted(os.listdir(SUB)):
        if not (fname.startswith("test_engine_") and fname.endswith(".cpp")):
            continue
        path = os.path.join(SUB, fname)
        with open(path, "r", encoding="utf-8", errors="replace") as f:
            text = f.read()
        for m in MACRO_RE.finditer(text):
            argtext = extract_call(text, m.end() - 1)
            if argtext is None:
                continue
            args = split_top_args(argtext)
            if not args:
                continue
            name = args[0].strip()
            yaml = first_string_arg(argtext[argtext.index(",") + 1:]) if "," in argtext else None
            # first string literal after the name argument
            rest = argtext.split(",", 1)[1] if "," in argtext else ""
            yaml = first_string_arg(rest)
            if yaml is None:
                continue
            line = text.count("\n", 0, m.start()) + 1
            cases.append((f"{fname}:{line}:{name}", yaml))
    return cases


# ---------------------------------------------------------------------------
# synthetic fuzz subjects (deterministic LCG)
# ---------------------------------------------------------------------------

class LCG:
    def __init__(self, seed):
        self.s = seed & 0xFFFFFFFFFFFFFFFF

    def next(self):
        self.s = (self.s * 6364136223846793005 + 1442695040888963407) & 0xFFFFFFFFFFFFFFFF
        return self.s >> 33

    def below(self, n):
        return self.next() % n


TOKENS = [
    b"a", b"foo", b"bar baz", b"123", b"1.5", b"null", b"~", b"true",
    b"[", b"]", b"{", b"}", b",", b":", b": ", b"-", b"- ", b"? ", b"---",
    b"...", b"# comment\n", b"\n", b"  ", b"    ", b"'sq'", b'"dq"',
    b"|", b">", b"|-", b">-", b"|+", b"&anch", b"*anch", b"!tag", b"!!str",
    b"%YAML 1.2\n", b"%TAG ! e!\n", b"\"esc\\n\"", b"'it''s'", b"|lit\n",
    b">fold\n", b"a: b", b"k:", b" v", b"\t", b"\xef\xbb\xbf",  # BOM
    b"x" * 40, b"\xc3\xa9",  # utf-8 e-acute
]


def gen_synthetic(count, seed):
    rng = LCG(seed)
    out = []
    for i in range(count):
        n = 1 + rng.below(24)
        subj = b"".join(TOKENS[rng.below(len(TOKENS))] for _ in range(n))
        out.append((f"synth:{seed}:{i}", subj))
    return out


def main():
    cases = extract_engine_cases()
    # dedupe by yaml bytes, keep first name
    seen = {}
    uniq = []
    for name, yaml in cases:
        if yaml not in seen:
            seen[yaml] = name
            uniq.append((name, yaml))
    synth = gen_synthetic(400, seed=20261124)
    for name, yaml in synth:
        if yaml not in seen:
            seen[yaml] = name
            uniq.append((name, yaml))
    here = os.path.dirname(os.path.abspath(__file__))
    out = os.path.join(here, "manifest.txt")
    with open(out, "w", encoding="ascii") as f:
        for name, yaml in uniq:
            f.write(f"{name} {yaml.hex()}\n")
    print(f"wrote {out}: {len(uniq)} cases ({len(cases)} engine-test, {len(synth)} synth, deduped)")


if __name__ == "__main__":
    sys.exit(main())
