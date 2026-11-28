#[test]
fn smoke_all_harnesses() {
    let inputs: &[&[u8]] = &[
        b"",
        b"a: [1, 2, {b: \"x\\ny\"}]\n",
        b"base: &b {x: 1, y: 2}\nout: {<<: *b, y: 3}\n",
        b"[&a hello, *a]",
        b"{\"a\":[1,true,null],\"b\":{\"c\":\"x\"}}",
        b"[unterminated",
        b"%TAG !e! tag:example.com,2026:\n--- !e!thing [!!str x]\n",
        b"\x00\xff\\P\n'quoted'",
        b"0x1.2p-2",
    ];
    for &input in inputs {
        ryml_fuzz::yaml_tree(input);
        ryml_fuzz::json_tree(input);
        ryml_fuzz::yaml_ints_resize(input);
        ryml_fuzz::yaml_ints_noresize(input);
        ryml_fuzz::json_ints_resize(input);
        ryml_fuzz::json_ints_noresize(input);
        ryml_fuzz::parse_emit_parse(input);
        ryml_fuzz::resolve(input);
        ryml_fuzz::scalar_filters_conversions(input);
        ryml_fuzz::tree_mutations(input);
        ryml_fuzz::fixed_capacity(input);
    }
}
