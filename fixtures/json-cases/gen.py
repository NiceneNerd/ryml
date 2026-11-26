#!/usr/bin/env python3
"""Generate the Phase 2 JSON parser-differential corpus.

The cases cover the dedicated JSON state handlers: nesting transitions,
trailing commas, special-scalar boundaries, quoted filtering, malformed
input, comments/whitespace and ryml's deliberately lenient root scalars.

Output lines: `<name> <hex-json>`. Deterministic: same inputs -> same file.
"""
import os

HERE = os.path.dirname(os.path.abspath(__file__))

CASES = [
    ("empty", ""),
    ("spaces", " \t\r\n  "),
    ("comment_only", "# comment\n  # another\n"),
    ("utf8_bom", "\xef\xbb\xbf[1]"),
    ("seq_empty", "[]"),
    ("seq_one", "[1]"),
    ("seq_many", "[1,2,3]"),
    ("seq_trailing_comma", "[1,]"),
    ("seq_leading_comma", "[,1]"),
    ("seq_double_comma", "[1,,2]"),
    ("seq_special", "[true,false,null]"),
    ("seq_special_bad_true", "[truee]"),
    ("seq_special_bad_false", "[false#err]"),
    ("seq_special_bad_null", "[null_]"),
    ("seq_string", '["abc"]'),
    ("seq_string_empty", '[""]'),
    ("seq_string_escape", '["a\\nb\\t\\"c"]'),
    ("seq_string_unicode_escape", '["\\u0041"]'),
    ("seq_unquoted", "[abc]"),
    ("seq_number_shapes", "[0,-1,1.5,1e3]"),
    ("seq_nested_empty", "[[],[]]"),
    ("seq_nested", "[[1],[2,[3]]]"),
    ("seq_map", '[{"a":1}]'),
    ("seq_maps", '[{"a":1},{"b":2}]'),
    ("seq_multiline", "[\n  1,\n  2\n]"),
    ("seq_comment", "[1, # c\n 2]"),
    ("seq_crlf", "[\r\n 1,\r\n 2\r\n]"),
    ("seq_tabs", "[\t1,\t2\t]"),
    ("seq_missing_close", "[1,2"),
    ("seq_missing_comma", "[1 2]"),
    ("seq_bad_token", "[}]"),
    ("map_empty", "{}"),
    ("map_one", '{"a":1}'),
    ("map_many", '{"a":1,"b":2}'),
    ("map_trailing_comma", '{"a":1,}'),
    ("map_leading_comma", '{,"a":1}'),
    ("map_special", '{"a":true,"b":false,"c":null}'),
    ("map_special_bad", '{"a":truee}'),
    ("map_string", '{"a":"b"}'),
    ("map_string_escape", '{"a":"b\\nc"}'),
    ("map_string_empty", '{"":""}'),
    ("map_unquoted_value", '{"a":abc}'),
    ("map_number_shapes", '{"a":0,"b":-1.5,"c":1e3}'),
    ("map_nested_map", '{"a":{"b":1}}'),
    ("map_nested_seq", '{"a":[1,2]}'),
    ("map_nested_mixed", '{"a":{"b":[1,{"c":2}]}}'),
    ("map_multiline", '{\n "a": 1,\n "b": 2\n}'),
    ("map_comment", '{"a":1, # c\n "b":2}'),
    ("map_crlf", '{\r\n "a": 1,\r\n "b": 2\r\n}'),
    ("map_missing_colon", '{"a" 1}'),
    ("map_missing_value", '{"a":}'),
    ("map_missing_close", '{"a":1'),
    ("map_single_quoted_key", "{'a':1}"),
    ("map_unquoted_key", "{a:1}"),
    ("root_true", "true"),
    ("root_false", "false"),
    ("root_null", "null"),
    ("root_number", "1.5"),
    ("root_string", '"abc"'),
    ("root_string_escape", '"a\\nb"'),
    ("root_string_empty", '""'),
    ("root_plain", "abc"),
    ("root_plain_true_suffix", "truee"),
    ("root_plain_single_quoted", "'abc'"),
    ("root_colon", '{"a":1}'),
    ("root_leading_ws", "  \n\t [1]"),
    ("root_trailing_token", "[1] x"),
    ("root_double_scalar", '"a" "b"'),
    ("root_colon_scalar", 'abc: def'),
    ("root_map_scalar", '{"a":1} extra'),
    ("root_seq_scalar", "[1] extra"),
    ("root_plain_colon", "abc:def"),
    ("root_multiline", "[\n1\n]\n"),
    ("root_crlf", "[\r\n1\r\n]\r\n"),
    ("empty_nested_seq", "[[]]"),
    ("empty_nested_map", "[{}]"),
    ("deep", '{"a":[{"b":[[{"c":null}]]}]}'),
    ("closes", '[[[[]]]]'),
    ("many_closes", '{"a":{"b":{"c":[]}}}'),
    ("trailing_after_close", "[]{}"),
]


def main():
    path = os.path.join(HERE, "manifest.txt")
    with open(path, "w", encoding="ascii") as out:
        for name, subject in CASES:
            out.write(f"{name} {subject.encode('utf-8').hex()}\n")
    print(f"wrote {path}: {len(CASES)} cases")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
