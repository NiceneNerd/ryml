//! Phase 4 scalar-formatting differential against c4core.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::process::Command;

use ryml::{ByteChar, ToScalar, write_scalar};

fn oracle_bin() -> String {
    std::env::var("RYML_ORACLE_BIN").unwrap_or_else(|_| {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../build-oracle/oracle-cpp")
            .to_string_lossy()
            .into_owned()
    })
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn check<T: ToScalar>(ty: &str, bits: &[u8], value: T) {
    let output = Command::new(oracle_bin())
        .arg("scalar-write")
        .arg(ty)
        .arg(hex(bits))
        .output()
        .expect("run scalar-write oracle");
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    let rest = text.trim().strip_prefix("ok ").unwrap();
    let (len, expected_hex) = rest.split_once(' ').unwrap();
    let len: usize = len.parse().unwrap();
    assert_eq!(expected_hex.len(), len * 2);
    let mut out = [0; 128];
    let actual = write_scalar(value, &mut out).unwrap();
    assert!(actual.is_complete());
    assert_eq!(actual.required, len, "{ty} {}", hex(bits));
    assert_eq!(hex(actual.bytes), expected_hex, "{ty} {}", hex(bits));
}

#[test]
#[ignore = "Phase 4 scalar-write differential; run through gate phase-4"]
fn integer_bool_and_char() {
    check("bool", &[0], false);
    check("bool", &[1], true);
    check("char", &[0], ByteChar(0));
    check("char", &[0xff], ByteChar(0xff));
    check("i8", &(-128i8).to_ne_bytes(), -128i8);
    check("i16", &(-12345i16).to_ne_bytes(), -12345i16);
    check("i32", &i32::MIN.to_ne_bytes(), i32::MIN);
    check("i64", &i64::MIN.to_ne_bytes(), i64::MIN);
    check("u8", &u8::MAX.to_ne_bytes(), u8::MAX);
    check("u16", &u16::MAX.to_ne_bytes(), u16::MAX);
    check("u32", &u32::MAX.to_ne_bytes(), u32::MAX);
    check("u64", &u64::MAX.to_ne_bytes(), u64::MAX);
}

#[test]
#[ignore = "Phase 4 scalar-write differential; run through gate phase-4"]
fn float_styles_and_specials() {
    for value in [
        0.0,
        -0.0,
        1.0,
        10000.0,
        100000.0,
        1000000.0,
        0.0001,
        0.00001,
        0.000001,
        123456.0,
        1234567.0,
        1e20,
        1e-20,
        f64::NAN,
        -f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ] {
        check("f64", &value.to_ne_bytes(), value);
    }
    for value in [0.0f32, -0.0, 1e6, 1e-5, 1234567.0, f32::NAN, f32::INFINITY] {
        check("f32", &value.to_ne_bytes(), value);
    }
}

#[test]
fn short_buffer_required() {
    let mut out = [0xa5; 2];
    let result = write_scalar(1234567.0, &mut out).unwrap();
    assert_eq!(result.required, 12);
    assert!(!result.is_complete());
    assert!(result.bytes.is_empty());
    assert_eq!(out, [0xa5; 2]);
}

#[test]
#[ignore = "Phase 4 scalar-write differential; run through gate phase-4"]
fn scalar_vs_live_oracle() {
    let mut state = 0x4d59_5df4_d0f3_3173u64;
    for _ in 0..1024 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        check("f64", &state.to_ne_bytes(), f64::from_bits(state));
        let bits = state as u32;
        check("f32", &bits.to_ne_bytes(), f32::from_bits(bits));
    }
    for value in [i64::MIN, -1, 0, 1, i64::MAX] {
        check("i64", &value.to_ne_bytes(), value);
    }
    for value in [0, 1, u64::MAX] {
        check("u64", &value.to_ne_bytes(), value);
    }
}
