#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    ryml_fuzz::scalar_filters_conversions(data);
});
