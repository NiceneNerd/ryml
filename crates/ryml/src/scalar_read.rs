//! Typed scalar reads.
//!
//! Convert scalar bytes into integers, floats, booleans and other types.
//! Overflow wraps. Floating-point conversion accepts a valid prefix and the
//! YAML special values.

use core::fmt;

use crate::NodeId;

/// A scalar could not be converted to the requested type.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScalarError;

impl fmt::Display for ScalarError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid scalar")
    }
}

impl core::error::Error for ScalarError {}

/// A tree node did not contain the requested readable scalar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadError {
    /// The node's `VAL` bit is clear.
    MissingValue {
        /// The node being read.
        node: NodeId,
    },
    /// The node's `KEY` bit is clear.
    MissingKey {
        /// The node being read.
        node: NodeId,
    },
    /// The scalar exists but conversion failed.
    InvalidScalar {
        /// The node being read.
        node: NodeId,
        /// The conversion failure.
        source: ScalarError,
    },
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReadError::MissingValue { node } => write!(f, "node {} has no value", node.get()),
            ReadError::MissingKey { node } => write!(f, "node {} has no key", node.get()),
            ReadError::InvalidScalar { node, .. } => {
                write!(f, "node {} contains an invalid scalar", node.get())
            }
        }
    }
}

impl core::error::Error for ReadError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            ReadError::InvalidScalar { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// A single raw byte (`u8`), not a Rust Unicode `char`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ByteChar(pub u8);

/// Convert scalar bytes into this type.
///
/// Integer overflow wraps. Floating-point conversion accepts a valid prefix
/// and the YAML special values.
pub trait FromScalar: Sized {
    /// Convert `bytes`, or report that they are not valid for this type.
    fn from_scalar(bytes: &[u8]) -> Result<Self, ScalarError>;
}

/// Parse `bytes` as type `T`.
pub fn parse_scalar<T: FromScalar>(bytes: &[u8]) -> Result<T, ScalarError> {
    T::from_scalar(bytes)
}

fn strip_plus(mut bytes: &[u8]) -> &[u8] {
    if bytes.first() == Some(&b'+') {
        bytes = &bytes[1..];
    }
    bytes
}

macro_rules! impl_integer {
    ($t:ty, signed) => {
        impl FromScalar for $t {
            fn from_scalar(bytes: &[u8]) -> Result<Self, ScalarError> {
                let bytes = strip_plus(bytes);
                let (negative, bytes) = match bytes.first() {
                    Some(b'-') => (true, &bytes[1..]),
                    _ => (false, bytes),
                };
                if bytes.is_empty() {
                    return Err(ScalarError);
                }
                let (radix, digits) = if bytes.len() >= 2 && bytes[0] == b'0' {
                    match bytes[1] {
                        b'x' | b'X' => (16, &bytes[2..]),
                        b'b' | b'B' => (2, &bytes[2..]),
                        b'o' | b'O' => (8, &bytes[2..]),
                        _ => (10, bytes),
                    }
                } else {
                    (10, bytes)
                };
                if digits.is_empty() {
                    return Err(ScalarError);
                }
                let mut value = 0 as $t;
                for &byte in digits {
                    let digit = match byte {
                        b'0'..=b'9' => byte - b'0',
                        b'a'..=b'f' => byte - b'a' + 10,
                        b'A'..=b'F' => byte - b'A' + 10,
                        _ => return Err(ScalarError),
                    };
                    if digit >= radix {
                        return Err(ScalarError);
                    }
                    value = value.wrapping_mul(radix as $t).wrapping_add(digit as $t);
                }
                if negative {
                    value = value.wrapping_neg();
                }
                Ok(value)
            }
        }
    };
    ($t:ty, unsigned) => {
        impl FromScalar for $t {
            fn from_scalar(bytes: &[u8]) -> Result<Self, ScalarError> {
                let bytes = strip_plus(bytes);
                if bytes.first() == Some(&b'-') || bytes.is_empty() {
                    return Err(ScalarError);
                }
                let (radix, digits) = if bytes.len() >= 2 && bytes[0] == b'0' {
                    match bytes[1] {
                        b'x' | b'X' => (16, &bytes[2..]),
                        b'b' | b'B' => (2, &bytes[2..]),
                        b'o' | b'O' => (8, &bytes[2..]),
                        _ => (10, bytes),
                    }
                } else {
                    (10, bytes)
                };
                if digits.is_empty() {
                    return Err(ScalarError);
                }
                let mut value = 0 as $t;
                for &byte in digits {
                    let digit = match byte {
                        b'0'..=b'9' => byte - b'0',
                        b'a'..=b'f' => byte - b'a' + 10,
                        b'A'..=b'F' => byte - b'A' + 10,
                        _ => return Err(ScalarError),
                    };
                    if digit >= radix {
                        return Err(ScalarError);
                    }
                    value = value.wrapping_mul(radix as $t).wrapping_add(digit as $t);
                }
                Ok(value)
            }
        }
    };
}

impl_integer!(i8, signed);
impl_integer!(i16, signed);
impl_integer!(i32, signed);
impl_integer!(i64, signed);
impl_integer!(isize, signed);
impl_integer!(u8, unsigned);
impl_integer!(u16, unsigned);
impl_integer!(u32, unsigned);
impl_integer!(u64, unsigned);
impl_integer!(usize, unsigned);

impl FromScalar for bool {
    fn from_scalar(bytes: &[u8]) -> Result<Self, ScalarError> {
        match strip_plus(bytes) {
            b"1" | b"true" | b"True" | b"TRUE" => Ok(true),
            b"0" | b"false" | b"False" | b"FALSE" => Ok(false),
            // The integral fallback is below scalar_deserialize()'s one
            // leading-plus removal, so pass the original input here.
            _ => i32::from_scalar(bytes).map(|value| value != 0),
        }
    }
}

impl FromScalar for ByteChar {
    fn from_scalar(bytes: &[u8]) -> Result<Self, ScalarError> {
        let bytes = strip_plus(bytes);
        if bytes.len() == 1 {
            Ok(ByteChar(bytes[0]))
        } else {
            Err(ScalarError)
        }
    }
}

fn ascii_prefix<const N: usize>(bytes: &[u8], expected: &[u8; N]) -> bool {
    bytes.len() >= N && bytes[..N].eq_ignore_ascii_case(expected)
}

fn pow16_f32(exponent: i16) -> f32 {
    let mut result = 1.0f32;
    if exponent >= 0 {
        for _ in 0..exponent {
            result *= 16.0;
        }
    } else {
        for _ in 0..exponent.wrapping_neg() {
            result /= 16.0;
        }
    }
    result
}

fn pow16_f64(exponent: i16) -> f64 {
    let mut result = 1.0f64;
    if exponent >= 0 {
        for _ in 0..exponent {
            result *= 16.0;
        }
    } else {
        for _ in 0..exponent.wrapping_neg() {
            result /= 16.0;
        }
    }
    result
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        // These ranges intentionally reproduce c4core's scan_rhex(): a/f are
        // 0..5, not the conventional 10..15.
        b'a'..=b'f' => Some(byte - b'a'),
        b'A'..=b'F' => Some(byte - b'A'),
        _ => None,
    }
}

macro_rules! impl_float {
    ($t:ty, $pow:ident) => {
        impl FromScalar for $t {
            fn from_scalar(original: &[u8]) -> Result<Self, ScalarError> {
                let bytes = strip_plus(original);
                if bytes.is_empty() {
                    return Err(ScalarError);
                }
                match bytes {
                    b".nan" | b".Nan" | b".NaN" | b".NAN" => return Ok(<$t>::NAN),
                    b".inf" | b".Inf" | b".INF" => return Ok(<$t>::INFINITY),
                    b"-.inf" | b"-.Inf" | b"-.INF" => return Ok(<$t>::NEG_INFINITY),
                    _ => {}
                }

                let (negative, unsigned) = match bytes.first() {
                    Some(b'-') => (true, &bytes[1..]),
                    _ => (false, bytes),
                };
                let hex_bytes = if unsigned.len() >= 2
                    && unsigned[0] == b'0'
                    && matches!(unsigned[1], b'x' | b'X')
                {
                    Some(&unsigned[2..])
                } else if unsigned.len() >= 3
                    && unsigned[0] == b'+'
                    && unsigned[1] == b'0'
                    && matches!(unsigned[2], b'x' | b'X')
                {
                    // atof() performs its own sign removal after the YAML
                    // layer, so a second '+' is accepted only on the hex path.
                    Some(&unsigned[3..])
                } else {
                    None
                };
                if let Some(bytes) = hex_bytes {
                    let mut value = 0.0 as $t;
                    let mut pos = 0;
                    while pos < bytes.len() {
                        match bytes[pos] {
                            b'.' => {
                                pos += 1;
                                break;
                            }
                            b'p' | b'P' => break,
                            byte => {
                                let Some(digit) = hex_digit(byte) else {
                                    return Err(ScalarError);
                                };
                                value = value * 16.0 + digit as $t;
                                pos += 1;
                            }
                        }
                    }
                    let mut power = None;
                    if pos < bytes.len() && matches!(bytes[pos], b'p' | b'P') {
                        power = Some(pos + 1);
                    } else {
                        let mut digit = 0.0625 as $t;
                        while pos < bytes.len() {
                            if matches!(bytes[pos], b'p' | b'P') {
                                power = Some(pos + 1);
                                break;
                            }
                            let Some(value_digit) = hex_digit(bytes[pos]) else {
                                return Err(ScalarError);
                            };
                            value += digit * value_digit as $t;
                            digit /= 16.0;
                            pos += 1;
                        }
                    }
                    if let Some(power_pos) = power {
                        let mut exponent = &bytes[power_pos..];
                        if exponent.first() == Some(&b'+') {
                            exponent = &exponent[1..];
                        }
                        if exponent.is_empty() {
                            return Err(ScalarError);
                        }
                        let exponent = i16::from_scalar(exponent)?;
                        value *= $pow(exponent);
                    }
                    return Ok(if negative { -value } else { value });
                }

                if ascii_prefix(unsigned, b"inf") {
                    return Ok(if negative {
                        <$t>::NEG_INFINITY
                    } else {
                        <$t>::INFINITY
                    });
                }
                if ascii_prefix(unsigned, b"nan") {
                    let value = <$t>::NAN;
                    return Ok(if negative { -value } else { value });
                }

                let mut end = usize::from(negative);
                let mut digits = 0usize;
                let mut nonzero = false;
                while end < bytes.len() && bytes[end].is_ascii_digit() {
                    nonzero |= bytes[end] != b'0';
                    digits += 1;
                    end += 1;
                }
                if end < bytes.len() && bytes[end] == b'.' {
                    end += 1;
                    while end < bytes.len() && bytes[end].is_ascii_digit() {
                        nonzero |= bytes[end] != b'0';
                        digits += 1;
                        end += 1;
                    }
                }
                if digits == 0 {
                    return Err(ScalarError);
                }
                if end < bytes.len() && matches!(bytes[end], b'e' | b'E') {
                    let exponent_mark = end;
                    end += 1;
                    if end < bytes.len() && matches!(bytes[end], b'+' | b'-') {
                        end += 1;
                    }
                    let exponent_start = end;
                    while end < bytes.len() && bytes[end].is_ascii_digit() {
                        end += 1;
                    }
                    if end == exponent_start {
                        end = exponent_mark;
                    }
                }
                let number = core::str::from_utf8(&bytes[..end]).map_err(|_| ScalarError)?;
                let value = number.parse::<$t>().map_err(|_| ScalarError)?;
                if value.is_infinite() || (value == 0.0 && nonzero) {
                    return Err(ScalarError);
                }
                Ok(value)
            }
        }
    };
}

impl_float!(f32, pow16_f32);
impl_float!(f64, pow16_f64);
