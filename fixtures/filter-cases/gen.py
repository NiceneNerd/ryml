#!/usr/bin/env python3
"""Generate the filter differential corpus (fixtures/filter-cases/manifest.txt).

Each manifest line is:
    <style> <indentation> <chomp> <hex-subject>
style: plain | squoted | dquoted | literal | folded
chomp: clip | strip | keep (ignored for plain/squoted/dquoted)

The corpus is deterministic (fixed LCG seed) so the oracle baseline is
reproducible. Hand-written edge cases come first, then generated fuzz-ish
cases over a style-relevant alphabet.
"""

import os

OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "manifest.txt")

CASES = []


def add(style, ind, chomp, subject: bytes):
    CASES.append((style, ind, chomp, subject.hex()))


def b(s: str) -> bytes:
    return s.encode("latin-1")


# ---------------------------------------------------------------- plain
PLAIN = [
    b(""),
    b("a"),
    b("hello world"),
    b("  leading spaces"),
    b("trailing spaces   "),
    b("a  b   c"),
    b("line1\nline2"),
    b("line1\n  line2"),
    b("line1\n    line2\n      line3"),
    b("a\n\nb"),
    b("a\n\n\nb"),
    b("a\n \nb"),
    b("a\n\t\nb"),
    b("a\r\nb"),
    b("a\rb"),
    b("a \r\n b"),
    b("a \n b"),
    b("a\t b"),
    b("\tstart with tab"),
    b("multi\nline\n\nfold\n  indented\nplain"),
    b("a\n   \n   b"),
    b("   "),
    b("\n"),
    b("\n\n\n"),
    b(" "),
    b("a b\tc"),
    b("ends with newline\n"),
    b("\xff\xfe binary-ish \x00 bytes"),
]
for ind in (0, 1, 2, 4):
    for s in PLAIN:
        add("plain", ind, "clip", s)

# ---------------------------------------------------------------- squoted
SQUO = [
    b(""),
    b("plain"),
    b("it''s"),
    b("''leading"),
    b("trailing''"),
    b("a''b''c"),
    b("line1\nline2"),
    b("line1\n\nline2"),
    b("line1\n\n\nline2"),
    b("trail \nnext"),
    b("trail  \n  next"),
    b("a\r\nb"),
    b("tab\there"),
    b("spaces   preserved   inside"),
    b("multi\n  line\n    fold"),
    b("\xff\x80 high bytes"),
]
for s in SQUO:
    add("squoted", 0, "clip", s)
# error cases: a lone quote (the closing quote is stripped by the parser
# before filtering, so a lone ' inside the subject is a syntax error)
add("squoted", 0, "clip", b("bad ' quote"))
add("squoted", 0, "clip", b("a'b"))
add("squoted", 0, "clip", b("'"))

# ---------------------------------------------------------------- dquoted
DQUO = [
    b(""),
    b("plain"),
    b('esc \\n \\t \\r \\" \\\\ \\/ \\0 \\a \\b \\f \\v \\e'),
    b("hex \\x41 \\x7a \\x00"),
    b("uni \\u00e9 \\u0041 \\U0001F600 \\U00010000"),
    b("nbsp \\_ nextline \\N ls \\L ps \\P"),
    b("space\\  tab\\\t"),
    b("line\\\n  continuation"),
    b("line\\\r\n  continuation"),
    b("multi\nline\n\nfold"),
    b("a \\ b"),
    b("\\L\\P\\L"),
    b("tail \\L"),
    b("mid \\L text \\P end"),
    b("\\u0041\\u0042\\u0043"),
    b("\xff\x80 raw bytes \\n"),
]
for s in DQUO:
    add("dquoted", 0, "clip", s)
# error cases
for s in [b("bad \\q escape"), b("trunc \\x4"), b("trunc \\u12"), b("badhex \\xZZ"), b("over \\U00110000"), b("end\\"), b("\\")]:
    add("dquoted", 0, "clip", s)

# ---------------------------------------------------------------- literal / folded
BLOCK = [
    b(""),
    b("\n"),
    b("\n\n\n"),
    b("   \n  \n"),
    b("line1\nline2\n"),
    b("line1\nline2"),
    b("line1\n\nline2\n"),
    b("line1\n\n\nline2\n"),
    b("  indented\n  lines\n"),
    b("    more\n  less\n"),
    b("trailing spaces   \nnext\n"),
    b("a\r\nb\r\n"),
    b("a\rb\r"),
    b("line with spaces only   \n\n  real\n"),
    b("no trailing newline"),
    b("x"),
    b("\xff\xfe\n\x00\n"),
]
for style in ("literal", "folded"):
    for chomp in ("clip", "strip", "keep"):
        for ind in (0, 1, 2, 3, 4):
            for s in BLOCK:
                add(style, ind, chomp, s)

# folded-specific line-mix cases
FOLD = [
    b("a\nb\nc\n"),
    b("a\n\nb\n\n\nc\n"),
    b("a\n  indented\nb\n"),
    b("a\n\n  indented\n\nb\n"),
    b("  lead\na\nb\n"),
    b("a\n    deep\n      deeper\nb\n"),
    b("a \nb\n"),
    b("a\n \nb\n"),
]
for chomp in ("clip", "strip", "keep"):
    for ind in (0, 2):
        for s in FOLD:
            add("folded", ind, chomp, s)


# ---------------------------------------------------------------- generated
class Lcg:
    def __init__(self, seed):
        self.s = seed & 0xFFFFFFFFFFFFFFFF

    def next(self):
        self.s = (self.s * 6364136223846793005 + 1442695040888963407) & 0xFFFFFFFFFFFFFFFF
        return self.s >> 16


ALPHABETS = {
    "plain": b"ab \t\n\r",
    "squoted": b"ab '\n\r\t",
    "dquoted": b"ab\\nxu0129 '\n\r\t",
    "literal": b"ab \n\r\t",
    "folded": b"ab \n\r\t",
}
CHOMPS = {"plain": ["clip"], "squoted": ["clip"], "dquoted": ["clip"],
          "literal": ["clip", "strip", "keep"], "folded": ["clip", "strip", "keep"]}

rng = Lcg(0xF17E2)
for style, alpha in ALPHABETS.items():
    for i in range(60):
        n = rng.next() % 40
        subj = bytes(alpha[rng.next() % len(alpha)] for _ in range(n))
        ind = rng.next() % 5
        chomp = CHOMPS[style][rng.next() % len(CHOMPS[style])]
        add(style, ind, chomp, subj)

with open(OUT, "w") as f:
    f.write("# style indentation chomp hex-subject\n")
    for style, ind, chomp, hx in CASES:
        f.write(f"{style} {ind} {chomp} {hx}\n")

print(f"wrote {len(CASES)} cases to {OUT}")
