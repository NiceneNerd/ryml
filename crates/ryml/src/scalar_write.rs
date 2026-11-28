//! Allocation-free typed scalar formatting.
//!
//! Format typed values into byte buffers for emission into YAML or JSON.
//! Overflow is reported as a required size.

use core::fmt;

use crate::{ByteChar, ScalarError};

/// The result of formatting a scalar into a caller-provided buffer.
///
/// `bytes` holds the formatted output when it fit; `required` is always the
/// total size needed.
#[derive(Debug)]
pub struct WriteOutcome<'a> {
    /// Formatted bytes, or an empty slice when the buffer was too small.
    pub bytes: &'a [u8],
    /// The required buffer size.
    pub required: usize,
}

impl WriteOutcome<'_> {
    /// Whether the complete formatted scalar fit in the buffer.
    pub fn is_complete(&self) -> bool {
        self.bytes.len() == self.required
    }
}

/// Conversion to rapidyaml's scalar text representation.
pub trait ToScalar {
    /// Format this value into `out`, reporting the required size on exhaustion.
    fn to_scalar(self, out: &mut [u8]) -> Result<WriteOutcome<'_>, ScalarError>;
}

/// Format a typed value into a byte buffer.
pub fn write_scalar<T: ToScalar>(
    value: T,
    out: &mut [u8],
) -> Result<WriteOutcome<'_>, ScalarError> {
    value.to_scalar(out)
}

fn finish<'a>(formatted: &[u8], out: &'a mut [u8]) -> WriteOutcome<'a> {
    if formatted.len() <= out.len() {
        out[..formatted.len()].copy_from_slice(formatted);
        WriteOutcome {
            bytes: &out[..formatted.len()],
            required: formatted.len(),
        }
    } else {
        WriteOutcome {
            bytes: &[],
            required: formatted.len(),
        }
    }
}

fn unsigned(mut value: u64, out: &mut [u8]) -> WriteOutcome<'_> {
    let mut buf = [0u8; 20];
    let mut pos = buf.len();
    loop {
        pos -= 1;
        buf[pos] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    finish(&buf[pos..], out)
}

fn signed(value: i64, out: &mut [u8]) -> WriteOutcome<'_> {
    if value < 0 {
        let mut buf = [0u8; 21];
        let mut magnitude = value.unsigned_abs();
        let mut pos = buf.len();
        loop {
            pos -= 1;
            buf[pos] = b'0' + (magnitude % 10) as u8;
            magnitude /= 10;
            if magnitude == 0 {
                break;
            }
        }
        pos -= 1;
        buf[pos] = b'-';
        finish(&buf[pos..], out)
    } else {
        unsigned(value as u64, out)
    }
}

macro_rules! impl_unsigned {
    ($($ty:ty),+ $(,)?) => {$ (
        impl ToScalar for $ty {
            fn to_scalar(self, out: &mut [u8]) -> Result<WriteOutcome<'_>, ScalarError> {
                Ok(unsigned(self as u64, out))
            }
        }
    )+ };
}

macro_rules! impl_signed {
    ($($ty:ty),+ $(,)?) => {$ (
        impl ToScalar for $ty {
            fn to_scalar(self, out: &mut [u8]) -> Result<WriteOutcome<'_>, ScalarError> {
                Ok(signed(self as i64, out))
            }
        }
    )+ };
}

impl_unsigned!(u8, u16, u32, u64, usize);
impl_signed!(i8, i16, i32, i64, isize);

impl ToScalar for bool {
    fn to_scalar(self, out: &mut [u8]) -> Result<WriteOutcome<'_>, ScalarError> {
        Ok(unsigned(u64::from(self), out))
    }
}

impl ToScalar for ByteChar {
    fn to_scalar(self, out: &mut [u8]) -> Result<WriteOutcome<'_>, ScalarError> {
        Ok(finish(&[self.0], out))
    }
}

struct Buffer {
    bytes: [u8; 64],
    len: usize,
}

impl Buffer {
    fn new() -> Self {
        Buffer {
            bytes: [0; 64],
            len: 0,
        }
    }

    fn as_slice(&self) -> &[u8] {
        &self.bytes[..self.len]
    }

    fn push(&mut self, byte: u8) -> Result<(), ScalarError> {
        if self.len == self.bytes.len() {
            return Err(ScalarError);
        }
        self.bytes[self.len] = byte;
        self.len += 1;
        Ok(())
    }

    fn extend(&mut self, bytes: &[u8]) -> Result<(), ScalarError> {
        if bytes.len() > self.bytes.len() - self.len {
            return Err(ScalarError);
        }
        self.bytes[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
        Ok(())
    }

    fn zeros(&mut self, count: usize) -> Result<(), ScalarError> {
        for _ in 0..count {
            self.push(b'0')?;
        }
        Ok(())
    }
}

impl fmt::Write for Buffer {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.extend(text.as_bytes()).map_err(|_| fmt::Error)
    }
}

fn exponent(mantissa_end: usize, text: &[u8]) -> Result<i32, ScalarError> {
    let mut pos = mantissa_end + 1;
    let mut negative = false;
    if text.get(pos) == Some(&b'-') {
        negative = true;
        pos += 1;
    } else if text.get(pos) == Some(&b'+') {
        pos += 1;
    }
    let start = pos;
    let mut value = 0i32;
    while let Some(&byte) = text.get(pos) {
        if !byte.is_ascii_digit() {
            return Err(ScalarError);
        }
        value = value
            .checked_mul(10)
            .and_then(|value| value.checked_add(i32::from(byte - b'0')))
            .ok_or(ScalarError)?;
        pos += 1;
    }
    if pos == start {
        return Err(ScalarError);
    }
    Ok(if negative { -value } else { value })
}

fn fixed_float(mantissa: &[u8], exp: i32) -> Result<Buffer, ScalarError> {
    let mut out = Buffer::new();
    let negative = mantissa.first() == Some(&b'-');
    if negative {
        out.push(b'-')?;
    }
    let start = usize::from(negative);
    let mut digits = Buffer::new();
    for &byte in &mantissa[start..] {
        if byte != b'.' {
            digits.push(byte)?;
        }
    }
    let point = exp + 1;
    if point <= 0 {
        out.extend(b"0.")?;
        out.zeros((-point) as usize)?;
        out.extend(digits.as_slice())?;
    } else if point as usize >= digits.len {
        out.extend(digits.as_slice())?;
        out.zeros(point as usize - digits.len)?;
    } else {
        let point = point as usize;
        out.extend(&digits.as_slice()[..point])?;
        out.push(b'.')?;
        out.extend(&digits.as_slice()[point..])?;
    }
    Ok(out)
}

fn scientific_float(mantissa: &[u8], exp: i32) -> Result<Buffer, ScalarError> {
    let mut out = Buffer::new();
    out.extend(mantissa)?;
    out.push(b'e')?;
    out.push(if exp < 0 { b'-' } else { b'+' })?;
    let magnitude = exp.unsigned_abs();
    if magnitude < 10 {
        out.push(b'0')?;
    }
    let mut digits = [0u8; 10];
    let formatted = unsigned(u64::from(magnitude), &mut digits);
    let bytes = if formatted.is_complete() {
        formatted.bytes
    } else {
        return Err(ScalarError);
    };
    out.extend(bytes)?;
    Ok(out)
}

#[derive(Clone)]
struct BigUint {
    limbs: [u64; 40],
    len: usize,
}

impl BigUint {
    fn new(value: u64) -> Self {
        let mut limbs = [0; 40];
        limbs[0] = value;
        BigUint {
            limbs,
            len: usize::from(value != 0),
        }
    }

    fn mul_small(&mut self, multiplier: u64) -> Result<(), ScalarError> {
        let mut carry = 0u128;
        for limb in &mut self.limbs[..self.len] {
            let product = u128::from(*limb) * u128::from(multiplier) + carry;
            *limb = product as u64;
            carry = product >> 64;
        }
        if carry != 0 {
            if self.len == self.limbs.len() {
                return Err(ScalarError);
            }
            self.limbs[self.len] = carry as u64;
            self.len += 1;
        }
        Ok(())
    }

    fn shl(&mut self, bits: usize) -> Result<(), ScalarError> {
        if self.len == 0 || bits == 0 {
            return Ok(());
        }
        let words = bits / 64;
        let rem = bits % 64;
        if self.len + words + usize::from(rem != 0) > self.limbs.len() {
            return Err(ScalarError);
        }
        let old_len = self.len;
        for i in (0..old_len).rev() {
            self.limbs[i + words] = self.limbs[i];
        }
        self.limbs[..words].fill(0);
        self.len += words;
        if rem != 0 {
            let mut carry = 0u64;
            for limb in &mut self.limbs[words..self.len] {
                let next = *limb >> (64 - rem);
                *limb = (*limb << rem) | carry;
                carry = next;
            }
            if carry != 0 {
                self.limbs[self.len] = carry;
                self.len += 1;
            }
        }
        Ok(())
    }

    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        if self.len != other.len {
            return self.len.cmp(&other.len);
        }
        for i in (0..self.len).rev() {
            let ordering = self.limbs[i].cmp(&other.limbs[i]);
            if ordering != core::cmp::Ordering::Equal {
                return ordering;
            }
        }
        core::cmp::Ordering::Equal
    }

    fn sub(&mut self, other: &Self) {
        let mut borrow = 0u64;
        for i in 0..self.len {
            let rhs = other.limbs.get(i).copied().unwrap_or(0);
            let (first, borrow1) = self.limbs[i].overflowing_sub(rhs);
            let (result, borrow2) = first.overflowing_sub(borrow);
            self.limbs[i] = result;
            borrow = u64::from(borrow1 || borrow2);
        }
        while self.len > 0 && self.limbs[self.len - 1] == 0 {
            self.len -= 1;
        }
    }
}

fn distance(decimal: u64, exp10: i32, mantissa: u64, exp2: i32) -> Result<BigUint, ScalarError> {
    let common2 = 0.max(-exp10).max(-exp2);
    let common5 = 0.max(-exp10);
    let mut decimal = BigUint::new(decimal);
    for _ in 0..(exp10 + common5) {
        decimal.mul_small(5)?;
    }
    decimal.shl((exp10 + common2) as usize)?;
    let mut binary = BigUint::new(mantissa);
    for _ in 0..common5 {
        binary.mul_small(5)?;
    }
    binary.shl((exp2 + common2) as usize)?;
    if decimal.cmp(&binary) == core::cmp::Ordering::Less {
        binary.sub(&decimal);
        Ok(binary)
    } else {
        decimal.sub(&binary);
        Ok(decimal)
    }
}

trait FloatDetails: Copy + PartialEq + fmt::LowerExp + core::str::FromStr {
    fn rational(self) -> (u64, i32);
}

impl FloatDetails for f64 {
    fn rational(self) -> (u64, i32) {
        let bits = self.abs().to_bits();
        let raw_exp = ((bits >> 52) & 0x7ff) as i32;
        let fraction = bits & ((1u64 << 52) - 1);
        if raw_exp == 0 {
            (fraction, -1022 - 52)
        } else {
            (fraction | (1u64 << 52), raw_exp - 1023 - 52)
        }
    }
}

impl FloatDetails for f32 {
    fn rational(self) -> (u64, i32) {
        let bits = self.abs().to_bits();
        let raw_exp = ((bits >> 23) & 0xff) as i32;
        let fraction = u64::from(bits & ((1u32 << 23) - 1));
        if raw_exp == 0 {
            (fraction, -126 - 23)
        } else {
            (fraction | (1u64 << 23), raw_exp - 127 - 23)
        }
    }
}

fn decimal_digits(mantissa: &[u8]) -> Result<(u64, usize, bool), ScalarError> {
    let negative = mantissa.first() == Some(&b'-');
    let start = usize::from(negative);
    let mut value = 0u64;
    let mut count = 0;
    for &byte in &mantissa[start..] {
        if byte == b'.' {
            continue;
        }
        if !byte.is_ascii_digit() {
            return Err(ScalarError);
        }
        value = value
            .checked_mul(10)
            .and_then(|value| value.checked_add(u64::from(byte - b'0')))
            .ok_or(ScalarError)?;
        count += 1;
    }
    Ok((value, count, negative))
}

fn candidate<T: FloatDetails>(
    value: T,
    digits: u64,
    count: usize,
    negative: bool,
    exp: i32,
    decrement: bool,
) -> Result<Option<(Buffer, u64)>, ScalarError> {
    let Some(decimal) = (if decrement {
        digits.checked_sub(1)
    } else {
        digits.checked_add(1)
    }) else {
        return Ok(None);
    };
    if decimal == 0 {
        return Ok(None);
    }
    let mut digit_buf = [0u8; 20];
    let formatted = unsigned(decimal, &mut digit_buf);
    if !formatted.is_complete() || formatted.bytes.len() != count {
        return Ok(None);
    }
    let mut mantissa = Buffer::new();
    if negative {
        mantissa.push(b'-')?;
    }
    mantissa.push(formatted.bytes[0])?;
    if count > 1 {
        mantissa.push(b'.')?;
        mantissa.extend(&formatted.bytes[1..])?;
    }
    let text = scientific_float(mantissa.as_slice(), exp)?;
    let parsed = core::str::from_utf8(text.as_slice())
        .map_err(|_| ScalarError)?
        .parse::<T>()
        .map_err(|_| ScalarError)?;
    if parsed == value {
        Ok(Some((mantissa, decimal)))
    } else {
        Ok(None)
    }
}

fn nearest_float<T: FloatDetails>(
    value: T,
    mantissa: &[u8],
    exp: i32,
) -> Result<Buffer, ScalarError> {
    let (digits, count, negative) = decimal_digits(mantissa)?;
    if digits == 0 {
        let mut out = Buffer::new();
        out.extend(mantissa)?;
        return Ok(out);
    }
    let mut best = Buffer::new();
    best.extend(mantissa)?;
    let mut best_digits = digits;
    let exp10 = exp - count as i32 + 1;
    let (binary, exp2) = value.rational();
    let mut best_distance = distance(digits, exp10, binary, exp2)?;
    for decrement in [true, false] {
        if let Some((next, decimal)) =
            candidate::<T>(value, digits, count, negative, exp, decrement)?
        {
            let next_distance = distance(decimal, exp10, binary, exp2)?;
            let ordering = next_distance.cmp(&best_distance);
            let closer = ordering == core::cmp::Ordering::Less;
            let even_tie =
                ordering == core::cmp::Ordering::Equal && decimal % 2 == 0 && best_digits % 2 == 1;
            if closer || even_tie {
                best = next;
                best_digits = decimal;
                best_distance = next_distance;
            }
        }
    }
    Ok(best)
}

fn format_float<T: FloatDetails>(
    value: T,
    out: &mut [u8],
) -> Result<WriteOutcome<'_>, ScalarError> {
    let mut scientific = Buffer::new();
    fmt::write(&mut scientific, format_args!("{value:e}")).map_err(|_| ScalarError)?;
    let text = scientific.as_slice();
    let e = text
        .iter()
        .position(|&byte| byte == b'e')
        .ok_or(ScalarError)?;
    let exp = exponent(e, text)?;
    let mantissa = nearest_float(value, &text[..e], exp)?;
    let formatted = if (-4..6).contains(&exp) {
        fixed_float(mantissa.as_slice(), exp)?
    } else {
        scientific_float(mantissa.as_slice(), exp)?
    };
    Ok(finish(formatted.as_slice(), out))
}

macro_rules! impl_float {
    ($ty:ty) => {
        impl ToScalar for $ty {
            fn to_scalar(self, out: &mut [u8]) -> Result<WriteOutcome<'_>, ScalarError> {
                if self.is_nan() {
                    Ok(finish(b".nan", out))
                } else if self == <$ty>::INFINITY {
                    Ok(finish(b".inf", out))
                } else if self == <$ty>::NEG_INFINITY {
                    Ok(finish(b"-.inf", out))
                } else {
                    format_float(self, out)
                }
            }
        }
    };
}

impl_float!(f32);
impl_float!(f64);
