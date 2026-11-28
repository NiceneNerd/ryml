#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    ryml_fuzz::parse_emit_parse(data);
});
