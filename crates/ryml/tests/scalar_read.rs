//! Typed scalar conversion, including the pinned C++ parser's edge cases.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ryml::{ByteChar, parse_scalar};

#[test]
fn integer_bases_and_wrapping() {
    assert_eq!(parse_scalar::<i32>(b"0123"), Ok(123));
    assert_eq!(parse_scalar::<i32>(b"+20"), Ok(20));
    assert_eq!(parse_scalar::<i32>(b"-0xaf"), Ok(-175));
    assert_eq!(parse_scalar::<u32>(b"0B101"), Ok(5));
    assert_eq!(parse_scalar::<i32>(b"0o17"), Ok(15));
    assert_eq!(parse_scalar::<i8>(b"128"), Ok(-128));
    assert_eq!(parse_scalar::<i8>(b"256"), Ok(0));
    assert_eq!(parse_scalar::<i8>(b"-129"), Ok(127));
    assert_eq!(parse_scalar::<u8>(b"256"), Ok(0));
    assert_eq!(parse_scalar::<u8>(b"257"), Ok(1));
    assert_eq!(parse_scalar::<i8>(b"0xff"), Ok(-1));
    assert_eq!(parse_scalar::<u64>(b"18446744073709551616"), Ok(0));
    assert_eq!(parse_scalar::<i64>(b"18446744073709551615"), Ok(-1));
    assert_eq!(parse_scalar::<isize>(b"-42"), Ok(-42));
    assert_eq!(parse_scalar::<usize>(b"42"), Ok(42));
    for invalid in [
        &b""[..],
        b" ",
        b" 1",
        b"1 ",
        b"1 2",
        b"12a",
        b"0x",
        b"0b",
        b"0o",
        b"0b102",
        b"+",
        b"++1",
    ] {
        assert!(parse_scalar::<i64>(invalid).is_err(), "{invalid:?}");
    }
    assert!(parse_scalar::<u8>(b"-0").is_err());
}

#[test]
fn bool_names_fallback() {
    for yes in [b"1".as_slice(), b"true", b"True", b"TRUE", b"+true"] {
        assert_eq!(parse_scalar::<bool>(yes), Ok(true));
    }
    for no in [b"0".as_slice(), b"false", b"False", b"FALSE", b"+FALSE"] {
        assert_eq!(parse_scalar::<bool>(no), Ok(false));
    }
    assert_eq!(parse_scalar::<bool>(b"2"), Ok(true));
    assert_eq!(parse_scalar::<bool>(b"-0b1"), Ok(true));
    assert_eq!(parse_scalar::<bool>(b"00"), Ok(false));
    assert_eq!(parse_scalar::<bool>(b"4294967296"), Ok(false));
    assert_eq!(parse_scalar::<bool>(b"4294967295"), Ok(true));
    for invalid in [b"tRue".as_slice(), b"truee", b"untrue", b"0.0", b""] {
        assert!(parse_scalar::<bool>(invalid).is_err());
    }
}

#[test]
fn raw_byte_chars() {
    for byte in [0, 0x7f, 0x80, 0xff] {
        assert_eq!(parse_scalar::<ByteChar>(&[byte]), Ok(ByteChar(byte)));
    }
    assert_eq!(parse_scalar::<ByteChar>(b"+a"), Ok(ByteChar(b'a')));
    assert_eq!(parse_scalar::<ByteChar>(b"++"), Ok(ByteChar(b'+')));
    assert_eq!(parse_scalar::<ByteChar>(b"~"), Ok(ByteChar(b'~')));
    for invalid in [b"".as_slice(), b"+", b"ab", "é".as_bytes()] {
        assert!(parse_scalar::<ByteChar>(invalid).is_err());
    }
}

#[test]
fn decimal_floats_and_specials() {
    for (src, expected) in [
        (b"34".as_slice(), 34.0),
        (b"34 ", 34.0),
        (b"34hg", 34.0),
        (b"34 gh", 34.0),
        (b"0.r3", 0.0),
        (b".2e2", 20.0),
        (b"4.e5", 400000.0),
        (b"1e", 1.0),
        (b"1e+", 1.0),
    ] {
        assert_eq!(parse_scalar::<f64>(src), Ok(expected), "{src:?}");
    }
    assert_eq!(parse_scalar::<f64>(b"-0"), Ok(-0.0));
    assert_eq!(
        parse_scalar::<f64>(b".nan").map(f64::to_bits),
        Ok(f64::NAN.to_bits())
    );
    assert_eq!(parse_scalar::<f64>(b"+.Inf"), Ok(f64::INFINITY));
    assert_eq!(parse_scalar::<f64>(b"-.INF"), Ok(f64::NEG_INFINITY));
    assert!(parse_scalar::<f32>(b"NaN").unwrap().is_nan());
    assert_eq!(parse_scalar::<f32>(b"-infinity"), Ok(f32::NEG_INFINITY));
    for invalid in [
        b"".as_slice(),
        b" ",
        b" 34",
        b".",
        b"-",
        b"not a float",
        b"8e888",
        b"1e-9999",
        b"-.nan",
        b".nAn",
        b".iNf",
        b".infff",
        b".Nannn",
    ] {
        assert!(parse_scalar::<f64>(invalid).is_err(), "{invalid:?}");
    }
}

#[test]
fn pinned_hex_float_quirks() {
    assert_eq!(parse_scalar::<f64>(b"0x1p+0"), Ok(1.0));
    assert_eq!(parse_scalar::<f64>(b"0x1p+1"), Ok(16.0));
    assert_eq!(parse_scalar::<f64>(b"0xap+0"), Ok(0.0));
    assert_eq!(parse_scalar::<f64>(b"0xf"), Ok(5.0));
    assert_eq!(parse_scalar::<f64>(b"0x1.2"), Ok(1.125));
    assert_eq!(parse_scalar::<f64>(b"0x"), Ok(0.0));
    assert_eq!(parse_scalar::<f64>(b"-0x1p2"), Ok(-256.0));
    for invalid in [b"0x1g".as_slice(), b"0x1p", b"0x1p+"] {
        assert!(parse_scalar::<f64>(invalid).is_err());
    }
}

#[cfg(feature = "alloc")]
#[test]
fn tree_reads_and_errors() {
    use ryml::{ReadError, parse};
    let tree = parse::parse_tree(b"123: 42\nanswer: 0x2a\nempty: ''\nnull:\nseq: [1]\n").unwrap();
    let numeric = tree.find_child(tree.root(), b"123").unwrap();
    assert_eq!(tree.read_key::<u16>(numeric), Ok(123));
    let answer = tree.find_child(tree.root(), b"answer").unwrap();
    assert_eq!(tree.read_val::<u32>(answer), Ok(42));
    assert!(matches!(
        tree.read_key::<u32>(answer),
        Err(ReadError::InvalidScalar { node, .. }) if node == answer
    ));
    assert!(
        tree.read_val::<u32>(tree.find_child(tree.root(), b"empty").unwrap())
            .is_err()
    );
    assert!(
        tree.read_val::<u32>(tree.find_child(tree.root(), b"null").unwrap())
            .is_err()
    );
    let seq = tree.find_child(tree.root(), b"seq").unwrap();
    assert_eq!(
        tree.read_val::<u32>(seq),
        Err(ReadError::MissingValue { node: seq })
    );
    assert_eq!(
        tree.read_key::<u32>(tree.child(seq, 0).unwrap()),
        Err(ReadError::MissingKey {
            node: tree.child(seq, 0).unwrap(),
        })
    );
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn actual(ty: &str, bytes: &[u8]) -> String {
    macro_rules! read {
        ($t:ty, $u:ty) => {
            match parse_scalar::<$t>(bytes) {
                Ok(value) => format!("ok {:x}", value as $u as u64),
                Err(_) => "err".to_string(),
            }
        };
    }
    match ty {
        "bool" => read!(bool, u8),
        "i8" => read!(i8, u8),
        "i16" => read!(i16, u16),
        "i32" => read!(i32, u32),
        "i64" => read!(i64, u64),
        "u8" => read!(u8, u8),
        "u16" => read!(u16, u16),
        "u32" => read!(u32, u32),
        "u64" => read!(u64, u64),
        "char" => match parse_scalar::<ByteChar>(bytes) {
            Ok(value) => format!("ok {:x}", value.0),
            Err(_) => "err".to_string(),
        },
        "f32" => match parse_scalar::<f32>(bytes) {
            Ok(value) => format!("ok {:x}", value.to_bits()),
            Err(_) => "err".to_string(),
        },
        "f64" => match parse_scalar::<f64>(bytes) {
            Ok(value) => format!("ok {:x}", value.to_bits()),
            Err(_) => "err".to_string(),
        },
        _ => panic!("unknown type"),
    }
}

#[test]
#[ignore = "Phase 3 scalar differential; run through `gate phase-3`"]
fn scalar_vs_live_oracle() {
    use std::process::Command;
    let Ok(bin) = std::env::var("RYML_ORACLE_BIN") else {
        eprintln!("RYML_ORACLE_BIN not set, skipping");
        return;
    };
    let cases: &[&[u8]] = &[
        b"",
        b"+",
        b"-",
        b"0",
        b"00",
        b"1",
        b"+1",
        b"-1",
        b"127",
        b"128",
        b"255",
        b"256",
        b"257",
        b"32768",
        b"65536",
        b"4294967295",
        b"4294967296",
        b"18446744073709551615",
        b"18446744073709551616",
        b"0xff",
        b"-0xaf",
        b"0B101",
        b"0o17",
        b"0x",
        b"0b102",
        b"12a",
        b" 1",
        b"1 ",
        b"true",
        b"TRUE",
        b"+true",
        b"false",
        b"False",
        b"tRue",
        b"a",
        b"+a",
        b"++",
        b"~",
        b"ab",
        b"34",
        b"34hg",
        b"34 gh",
        b"0.r3",
        b".1",
        b"1.",
        b".2e2",
        b"4.e5",
        b"1e",
        b"1e+",
        b"8e888",
        b"1e-9999",
        b"4.9406564584124654e-324",
        b"nan",
        b"NaN",
        b"-nan",
        b"nan(123)",
        b"inf",
        b"-inf",
        b"Infinity",
        b"+.Inf",
        b"-.INF",
        b".nan",
        b"-.nan",
        b".nAn",
        b"0x1p+0",
        b"0x1p+1",
        b"0x1p-1",
        b"0xap+0",
        b"0xf",
        b"0x1.2",
        b"0x",
        b"-0x",
        b"0x1g",
        b"0x1p",
        b"0x1p+",
        b"++0x1",
        b"++1",
        b"0x.p1",
        b"0x.p0",
        b"0xp0",
        b"0x1.p2",
        b"0x1.2p-2",
        b"0x1p0x2",
        b"0x1p32767",
        b"0x1p-32768",
        b"0e99999",
        b"0.000e-9999",
        b"1e000000000000000000",
        b"nan(",
        b"nan()",
        b"nan(a_b)",
        b"nan(abc)tail",
        b"infinite",
        b"infinityx",
        b"iNf",
        b"INFINITY",
        b"+inf",
        b"++inf",
        b"-infff",
        b"1_000",
        b"0xdeadBEEF",
        b"0O777",
        b"-0B11",
    ];
    for ty in [
        "bool", "i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64", "char", "f32", "f64",
    ] {
        for &bytes in cases {
            let output = Command::new(&bin)
                .args(["scalar-read", ty, &hex(bytes)])
                .output()
                .unwrap();
            assert!(output.status.success());
            let expected = String::from_utf8(output.stdout).unwrap();
            assert_eq!(actual(ty, bytes), expected.trim(), "{ty} {bytes:?}");
        }
    }
}
