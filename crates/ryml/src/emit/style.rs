use crate::NodeType;

use super::ScalarView;

fn wsnl(byte: u8) -> bool {
    matches!(byte, b' ' | b'\n' | b'\t' | b'\r')
}

pub(crate) fn squo(scalar: &[u8]) -> bool {
    for (i, &byte) in scalar.iter().enumerate() {
        if byte == b'\n' {
            if i > 0 && matches!(scalar[i - 1], b' ' | b'\t') {
                return false;
            }
            if i + 1 < scalar.len() && matches!(scalar[i + 1], b' ' | b'\t') {
                return false;
            }
        }
    }
    true
}

fn valid_bulk(scalar: &[u8], i: usize) -> bool {
    match scalar[i] {
        b':' => !wsnl(scalar[i + 1]),
        b'#' => !wsnl(scalar[i - 1]),
        _ => false,
    }
}

pub(crate) fn plain(scalar: ScalarView<'_>, flow: bool) -> bool {
    let s = scalar.bytes;
    if s.is_empty() {
        return !scalar.present;
    }
    if !squo(s) {
        return false;
    }
    match s[0] {
        b' ' | b'\n' | b'\t' | b'\r' | b'!' | b'&' | b'*' | b',' | b'"' | b'\'' | b'|' | b'>'
        | b'{' | b'}' | b'[' | b']' | b'#' | b'`' | b'%' | b'@' => return false,
        b'-' | b':' | b'?' if s.len() == 1 || matches!(s[1], b' ' | b'\t') => {
            return false;
        }
        _ => {}
    }
    for i in 1..s.len().saturating_sub(1) {
        match s[i] {
            b',' | b'{' | b'}' | b'[' | b']' if flow => return false,
            b':' | b'#' if !valid_bulk(s, i) => {
                return false;
            }
            _ => {}
        }
    }
    if s.len() > 1 {
        match s[s.len() - 1] {
            b' ' | b'\n' | b'\t' | b'\r' | b'#' | b':' => return false,
            b',' | b'{' | b'}' | b'[' | b']' if flow => return false,
            _ => {}
        }
    }
    true
}

pub(crate) fn choose_yaml(scalar: ScalarView<'_>, flow: bool) -> NodeType {
    if !scalar.bytes.is_empty() {
        if plain(scalar, flow) {
            NodeType::SCALAR_PLAIN
        } else if squo(scalar.bytes) {
            NodeType::SCALAR_SQUO
        } else {
            NodeType::SCALAR_DQUO
        }
    } else if scalar.present {
        NodeType::SCALAR_SQUO
    } else {
        NodeType::SCALAR_PLAIN
    }
}

fn integer(s: &[u8]) -> bool {
    if s.is_empty() {
        return false;
    }
    let signed = matches!(s[0], b'+' | b'-');
    let start = usize::from(signed);
    if start == s.len() {
        return false;
    }
    if s.len() >= start + 3 && s[start] == b'0' {
        let (radix, digits) = match s[start + 1] {
            b'x' | b'X' => (16, &s[start + 2..]),
            b'b' | b'B' => (2, &s[start + 2..]),
            b'o' | b'O' => (8, &s[start + 2..]),
            _ => (10, &s[start..]),
        };
        if radix != 10 {
            return digits.iter().all(|&b| match radix {
                16 => b.is_ascii_hexdigit(),
                8 => matches!(b, b'0'..=b'7'),
                _ => matches!(b, b'0' | b'1'),
            });
        }
    }
    s[start..].iter().all(u8::is_ascii_digit)
}

fn decimal(s: &[u8]) -> bool {
    let mut pos = usize::from(matches!(s.first(), Some(b'+' | b'-')));
    let mut intchars = false;
    let mut fracchars = false;
    while pos < s.len() {
        match s[pos] {
            b'0'..=b'9' => {
                intchars = true;
                pos += 1;
            }
            b'.' => {
                pos += 1;
                break;
            }
            b'e' | b'E' => {
                pos += 1;
                return exponent(s, pos, intchars, fracchars, false);
            }
            _ => return false,
        }
    }
    while pos < s.len() {
        match s[pos] {
            b'0'..=b'9' => {
                fracchars = true;
                pos += 1;
            }
            b'e' | b'E' => {
                pos += 1;
                return exponent(s, pos, intchars, fracchars, false);
            }
            _ => return false,
        }
    }
    intchars || fracchars
}

fn exponent(s: &[u8], mut pos: usize, intchars: bool, fracchars: bool, hex: bool) -> bool {
    if pos == s.len() || (!intchars && !fracchars) {
        return false;
    }
    if hex {
        if pos + 1 >= s.len() || !matches!(s[pos], b'+' | b'-') {
            return false;
        }
        pos += 1;
    } else if matches!(s[pos], b'+' | b'-') {
        pos += 1;
    }
    let start = pos;
    while pos < s.len() && s[pos].is_ascii_digit() {
        pos += 1;
    }
    pos == s.len() && pos > start
}

fn based_real(s: &[u8], radix: u32) -> bool {
    let valid = |b: u8| match radix {
        16 => b.is_ascii_hexdigit(),
        8 => matches!(b, b'0'..=b'7'),
        _ => matches!(b, b'0' | b'1'),
    };
    let mut pos = 0;
    let mut intchars = false;
    let mut fracchars = false;
    while pos < s.len() {
        let b = s[pos];
        if valid(b) {
            intchars = true;
            pos += 1;
        } else if b == b'.' {
            pos += 1;
            break;
        } else if matches!(b, b'p' | b'P') {
            return exponent(s, pos + 1, intchars, fracchars, true);
        } else {
            return false;
        }
    }
    while pos < s.len() {
        let b = s[pos];
        if valid(b) {
            fracchars = true;
            pos += 1;
        } else if matches!(b, b'p' | b'P') {
            return exponent(s, pos + 1, intchars, fracchars, true);
        } else {
            return false;
        }
    }
    intchars || fracchars
}

pub(crate) fn number(s: &[u8]) -> bool {
    if integer(s) {
        return true;
    }
    if s.is_empty() || s.iter().any(|b| wsnl(*b) || *b == 0) {
        return false;
    }
    let skip = usize::from(matches!(s[0], b'+' | b'-'));
    if s.len() >= skip + 3 {
        match s[skip] {
            b'i' => return matches!(&s[skip..], b"inf" | b"infinity"),
            b'n' => return &s[skip..] == b"nan",
            b'0' => match s[skip + 1] {
                b'x' | b'X' => return based_real(&s[skip + 2..], 16),
                b'b' | b'B' => return based_real(&s[skip + 2..], 2),
                b'o' | b'O' => return based_real(&s[skip + 2..], 8),
                _ => {}
            },
            _ => {}
        }
    }
    decimal(s)
}

pub(crate) fn inf3(s: &[u8]) -> bool {
    matches!(s, b"inf" | b"Inf" | b"INF")
}

pub(crate) fn nan3(s: &[u8]) -> bool {
    matches!(s, b"nan" | b"NaN" | b"Nan" | b"NAN")
}

fn special_json(s: &[u8]) -> bool {
    match s.len() {
        4 => {
            matches!(s, b"true" | b"null")
                || (s[0] == b'.' && (inf3(&s[1..]) || nan3(&s[1..])))
                || (matches!(s[0], b'-' | b'+') && inf3(&s[1..]))
        }
        5 => s == b"false" || (matches!(s[0], b'-' | b'+') && s[1] == b'.' && inf3(&s[2..])),
        3 => inf3(s) || nan3(s),
        _ => false,
    }
}

pub(crate) fn choose_json(s: &[u8]) -> NodeType {
    let plain_number = number(s) && (!(s.len() > 1 && s[0] == b'0') || s.contains(&b'.'));
    if plain_number || special_json(s) {
        NodeType::SCALAR_PLAIN
    } else {
        NodeType::SCALAR_DQUO
    }
}
