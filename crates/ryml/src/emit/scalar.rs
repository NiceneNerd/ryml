use crate::NodeType;

use super::style::{self, inf3, nan3};
use super::{EmitError, Emitter, Writer};

fn escaped_newlines<W: Writer>(
    em: &mut Emitter<W>,
    s: &[u8],
    mut i: usize,
) -> Result<usize, EmitError> {
    em.newl()?;
    loop {
        em.newl()?;
        i += 1;
        if i >= s.len() || s[i] != b'\n' {
            break;
        }
    }
    Ok(i - 1)
}

#[inline]
fn find_plain_newline(s: &[u8]) -> Option<usize> {
    if s.len() < 16 {
        s.iter().position(|&b| b == b'\n')
    } else {
        crate::swar::find_byte(s, b'\n')
    }
}

#[inline]
fn plain<W: Writer>(em: &mut Emitter<W>, s: &[u8], mut ilevel: u32) -> Result<(), EmitError> {
    if ilevel == 0 && (s.starts_with(b"...") || s.starts_with(b"---")) {
        em.indent(ilevel + 1)?;
        ilevel += 1;
    }
    if s.is_empty() {
        return Ok(());
    }
    let Some(mut i) = find_plain_newline(s) else {
        return em.write(s);
    };
    let mut pos = 0;
    loop {
        em.write(&s[pos..i])?;
        i = escaped_newlines(em, s, i)?;
        pos = i + 1;
        if pos < s.len() {
            em.indent(ilevel + 1)?;
        }
        i += 1;
        let Some(found) = find_plain_newline(&s[i..]) else {
            break;
        };
        i += found;
    }
    if pos < s.len() {
        em.write(&s[pos..])?;
    }
    Ok(())
}

#[inline]
fn dquo<W: Writer>(em: &mut Emitter<W>, s: &[u8]) -> Result<(), EmitError> {
    let mut pos = 0;
    em.byte(b'"')?;
    let mut i = 0;
    while let Some(found) = crate::swar::find_any5(&s[i..], [b'"', b'\\', b'\n', b'\r', 8]) {
        i += found;
        let escaped: &[u8] = match s[i] {
            b'"' | b'\\' => {
                em.write(&s[pos..i])?;
                em.byte(b'\\')?;
                em.byte(s[i])?;
                pos = i + 1;
                i += 1;
                continue;
            }
            b'\n' => b"\\n",
            b'\r' => b"\\r",
            8 => b"\\b",
            // The scanner only reports the five bytes above; keep a safe
            // pass-through so the emitter can never panic on a scanner bug.
            _ => {
                em.byte(s[i])?;
                pos = i + 1;
                i += 1;
                continue;
            }
        };
        em.write(&s[pos..i])?;
        em.write(escaped)?;
        pos = i + 1;
        i += 1;
    }
    if pos < s.len() {
        em.write(&s[pos..])?;
    }
    em.byte(b'"')
}

#[inline]
fn squo<W: Writer>(em: &mut Emitter<W>, s: &[u8], ilevel: u32) -> Result<(), EmitError> {
    let mut pos = 0;
    em.byte(b'\'')?;
    let mut i = 0;
    while let Some(found) = crate::swar::find_any5(&s[i..], [b'\n', b'\'', 0, 0, 0]) {
        i += found;
        if s[i] == b'\n' {
            em.write(&s[pos..i])?;
            i = escaped_newlines(em, s, i)?;
            if i < s.len() {
                em.indent(ilevel + 1)?;
            }
            pos = i + 1;
        } else {
            em.write(&s[pos..=i])?;
            em.byte(b'\'')?;
            pos = i + 1;
        }
        i += 1;
    }
    if pos < s.len() {
        em.write(&s[pos..])?;
    }
    em.byte(b'\'')
}

fn is_indented(s: &[u8], prev: usize, i: usize) -> bool {
    if prev == 0 && matches!(s.first(), Some(b' ' | b'\t')) {
        return true;
    }
    let mut pos = i;
    while pos < s.len() && s[pos] == b'\n' {
        pos += 1;
    }
    pos < s.len() && matches!(s[pos], b' ' | b'\t')
}

fn find_pair(s: &[u8], start: usize, pair: &[u8]) -> Option<usize> {
    if start >= s.len() {
        return None;
    }
    s[start..]
        .windows(pair.len())
        .position(|window| window == pair)
        .map(|pos| pos + start)
}

fn indented_block<W: Writer>(
    em: &mut Emitter<W>,
    s: &[u8],
    mut i: usize,
    ilevel: u32,
) -> Result<usize, EmitError> {
    loop {
        let space = find_pair(s, i, b"\n ");
        let tab = find_pair(s, i, b"\n\t");
        let found = match (space, tab) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        };
        let Some(pos) = found else {
            break;
        };
        let next = pos + 1;
        em.indent(ilevel + 1)?;
        em.write(&s[i..next])?;
        i = next;
    }
    if let Some(newline) = s[i..].iter().position(|&b| b == b'\n').map(|p| p + i) {
        let mut pos = newline;
        while pos < s.len() && s[pos] == b'\n' {
            pos += 1;
        }
        if pos == s.len() {
            pos = newline;
        }
        em.indent(ilevel + 1)?;
        em.write(&s[i..pos])?;
        i = pos;
    }
    Ok(i)
}

fn trailing_newlines(s: &[u8]) -> (&[u8], usize) {
    let trimmed_len = s.iter().rposition(|&b| b != b'\n').map_or(0, |p| p + 1);
    (&s[..trimmed_len], s.len() - trimmed_len)
}

fn explicit_indent(s: &[u8]) -> bool {
    let mut pos = 0;
    while pos < s.len() && matches!(s[pos], b'\n' | b'\r') {
        pos += 1;
    }
    pos < s.len() && matches!(s[pos], b' ' | b'\t')
}

fn literal<W: Writer>(em: &mut Emitter<W>, s: &[u8], ilevel: u32) -> Result<(), EmitError> {
    let (trimmed, end_newlines) = trailing_newlines(s);
    let newline_only = trimmed.is_empty() && !s.is_empty();
    em.byte(b'|')?;
    if explicit_indent(s) {
        em.byte(b'2')?;
    }
    if end_newlines > 1 || newline_only {
        em.byte(b'+')?;
    } else if end_newlines == 0 {
        em.byte(b'-')?;
    }
    if !trimmed.is_empty() {
        em.newl()?;
        let mut pos = 0;
        let mut i = 0;
        while let Some(found) = crate::swar::find_byte(&trimmed[i..], b'\n') {
            i += found;
            em.indent(ilevel + 1)?;
            em.write(&trimmed[pos..=i])?;
            pos = i + 1;
            i = pos;
        }
        if pos < trimmed.len() {
            em.indent(ilevel + 1)?;
            em.write(&trimmed[pos..])?;
        }
    }
    for _ in usize::from(!newline_only)..end_newlines {
        em.newl()?;
    }
    Ok(())
}

fn folded<W: Writer>(em: &mut Emitter<W>, s: &[u8], ilevel: u32) -> Result<(), EmitError> {
    let (trimmed, end_newlines) = trailing_newlines(s);
    let newline_only = trimmed.is_empty() && !s.is_empty();
    em.byte(b'>')?;
    if explicit_indent(s) {
        em.byte(b'2')?;
    }
    if end_newlines == 0 {
        em.byte(b'-')?;
    } else if end_newlines > 1 || newline_only {
        em.byte(b'+')?;
    }
    if !trimmed.is_empty() {
        em.newl()?;
        let mut pos = 0;
        let mut i = 0;
        while i < trimmed.len() {
            let Some(found) = crate::swar::find_byte(&trimmed[i..], b'\n') else {
                break;
            };
            i += found;
            if !is_indented(s, pos, i) {
                if pos < i {
                    em.indent(ilevel + 1)?;
                    em.write(&s[pos..i])?;
                    i = escaped_newlines(em, s, i)?;
                    pos = i + 1;
                } else if i + 1 < s.len() {
                    if s[i + 1] == b'\n' {
                        i += 1;
                        i = escaped_newlines(em, s, i)?;
                        pos = i + 1;
                    } else {
                        em.newl()?;
                        pos = i + 1;
                    }
                }
            } else {
                i += 1;
                em.indent(ilevel + 1)?;
                em.write(&s[pos..i])?;
                if pos > 0 || !matches!(s.first(), Some(b' ' | b'\t')) {
                    i = indented_block(em, s, i, ilevel)?;
                }
                pos = i;
                i = i.saturating_sub(1);
            }
            i += 1;
        }
        if pos < trimmed.len() {
            em.indent(ilevel + 1)?;
            em.write(&trimmed[pos..])?;
        }
    }
    for _ in usize::from(!newline_only)..end_newlines {
        em.newl()?;
    }
    Ok(())
}

#[inline]
pub(crate) fn block<W: Writer>(
    em: &mut Emitter<W>,
    s: &[u8],
    ty: NodeType,
) -> Result<(), EmitError> {
    if ty.has_any(NodeType::SCALAR_PLAIN) || ty.has_none(NodeType::SCALAR_STYLE) {
        plain(em, s, em.ilevel)
    } else if ty.has_any(NodeType::SCALAR_SQUO) {
        squo(em, s, em.ilevel)
    } else if ty.has_any(NodeType::SCALAR_DQUO) {
        dquo(em, s)
    } else if ty.has_any(NodeType::SCALAR_LITERAL) {
        literal(em, s, em.ilevel)
    } else {
        folded(em, s, em.ilevel)
    }
}

pub(crate) fn flow<W: Writer>(
    em: &mut Emitter<W>,
    s: &[u8],
    ty: NodeType,
) -> Result<(), EmitError> {
    if ty.has_any(NodeType::SCALAR_PLAIN) || ty.has_none(NodeType::SCALAR_STYLE) {
        plain(em, s, em.ilevel)
    } else if ty.has_any(NodeType::SCALAR_SQUO) {
        squo(em, s, em.ilevel)
    } else {
        dquo(em, s)
    }
}

fn json_naninf<W: Writer>(em: &mut Emitter<W>, s: &[u8]) -> Result<bool, EmitError> {
    if !matches!(s.len(), 3 | 4 | 5 | 8 | 9) {
        return Ok(false);
    }
    let first = s[0];
    let rest = &s[1..];
    let mut positive_inf = false;
    let mut negative_inf = false;
    let mut nan = false;
    if s.len() == 4 && first == b'.' {
        positive_inf = inf3(rest);
        nan = nan3(rest);
    } else if matches!(first, b'-' | b'+') {
        let is_inf = (rest.len() == 4 && rest[0] == b'.' && inf3(&rest[1..]))
            || (rest.len() == 3 && inf3(rest))
            || rest == b"infinity";
        positive_inf = is_inf && first == b'+';
        negative_inf = is_inf && first == b'-';
    } else if s == b"infinity" {
        positive_inf = true;
    } else if s.len() == 3 {
        positive_inf = inf3(s);
        nan = nan3(s);
    }
    if positive_inf {
        em.write(b"\".inf\"")?;
    } else if negative_inf {
        em.write(b"\"-.inf\"")?;
    } else if nan {
        em.write(b"\".nan\"")?;
    } else {
        return Ok(false);
    }
    Ok(true)
}

pub(crate) fn json_dquo<W: Writer>(em: &mut Emitter<W>, s: &[u8]) -> Result<(), EmitError> {
    let mut pos = 0;
    em.byte(b'"')?;
    let mut i = 0;
    while let Some(found) =
        crate::swar::find_any7(&s[i..], [b'"', b'\n', b'\t', b'\\', b'\r', 8, 12])
    {
        i += found;
        let escaped: &[u8] = match s[i] {
            b'"' => b"\\\"",
            b'\n' => b"\\n",
            b'\t' => b"\\t",
            b'\\' => b"\\\\",
            b'\r' => b"\\r",
            8 => b"\\b",
            12 => b"\\f",
            // The scanner only reports the seven bytes above; keep a safe
            // pass-through so the emitter can never panic on a scanner bug.
            _ => {
                em.byte(s[i])?;
                pos = i + 1;
                i += 1;
                continue;
            }
        };
        em.write(&s[pos..i])?;
        em.write(escaped)?;
        pos = i + 1;
        i += 1;
    }
    if pos < s.len() {
        em.write(&s[pos..])?;
    }
    em.byte(b'"')
}

fn json_number<W: Writer>(em: &mut Emitter<W>, s: &[u8]) -> Result<(), EmitError> {
    if s.iter().all(u8::is_ascii_digit)
        || (matches!(s.first(), Some(b'+' | b'-')) && s[1..].iter().all(u8::is_ascii_digit))
        || (s.len() >= 3 && integer_based(s))
    {
        return em.write(s);
    }
    if s.first() == Some(&b'-') && s.len() > 1 {
        let rest = &s[1..];
        if rest.starts_with(b".") {
            em.write(b"-0")?;
            em.write(rest)
        } else if rest.ends_with(b".") {
            em.write(s)?;
            em.byte(b'0')
        } else {
            em.write(s)
        }
    } else if s.starts_with(b".") {
        em.byte(b'0')?;
        em.write(s)
    } else if s.ends_with(b".") {
        em.write(s)?;
        em.byte(b'0')
    } else {
        em.write(s)
    }
}

fn integer_based(s: &[u8]) -> bool {
    let start = usize::from(matches!(s[0], b'+' | b'-'));
    if s.len() < start + 3 || s[start] != b'0' {
        return false;
    }
    let (radix, digits) = match s[start + 1] {
        b'x' | b'X' => (16, &s[start + 2..]),
        b'b' | b'B' => (2, &s[start + 2..]),
        b'o' | b'O' => (8, &s[start + 2..]),
        _ => return false,
    };
    digits.iter().all(|&b| match radix {
        16 => b.is_ascii_hexdigit(),
        8 => matches!(b, b'0'..=b'7'),
        _ => matches!(b, b'0' | b'1'),
    })
}

pub(crate) fn json_value<W: Writer>(
    em: &mut Emitter<W>,
    s: &[u8],
    present: bool,
    ty: NodeType,
) -> Result<(), EmitError> {
    if !s.is_empty() {
        let dquoted =
            ty.has_any(NodeType::VALQUO) || style::choose_json(s).has_any(NodeType::SCALAR_DQUO);
        if dquoted {
            json_dquo(em, s)
        } else if json_naninf(em, s)? {
            Ok(())
        } else if style::number(s) {
            json_number(em, s)
        } else {
            em.write(s)
        }
    } else if present || ty.has_any(NodeType::VALQUO | NodeType::VALTAG) {
        em.write(b"\"\"")
    } else {
        em.write(b"null")
    }
}

pub(crate) fn json_key<W: Writer>(em: &mut Emitter<W>, s: &[u8]) -> Result<(), EmitError> {
    if s.is_empty() {
        em.write(b"\"\"")
    } else if json_naninf(em, s)? {
        Ok(())
    } else {
        json_dquo(em, s)
    }
}
