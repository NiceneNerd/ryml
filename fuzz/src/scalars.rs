use ryml::filter::{self, Chomp, FilterError};
use ryml::{ByteChar, ToScalar, parse_scalar, write_scalar};

use crate::{MAX_OUTPUT, document};

#[derive(Clone, Copy)]
enum Style {
    Plain,
    Squoted,
    Dquoted,
    Literal,
    Folded,
}

fn run_filter(
    style: Style,
    src: &[u8],
    dst: &mut [u8],
    indentation: usize,
    chomp: Chomp,
) -> Result<usize, FilterError> {
    match style {
        Style::Plain => filter::filter_plain(src, dst, indentation),
        Style::Squoted => filter::filter_squoted(src, dst),
        Style::Dquoted => filter::filter_dquoted(src, dst),
        Style::Literal => filter::filter_block_literal(src, dst, indentation, chomp),
        Style::Folded => filter::filter_block_folded(src, dst, indentation, chomp),
    }
}

fn run_filter_inplace(
    style: Style,
    buf: &mut [u8],
    len: usize,
    cap: usize,
    indentation: usize,
    chomp: Chomp,
) -> Result<usize, FilterError> {
    match style {
        Style::Plain => filter::filter_plain_inplace(buf, len, cap, indentation),
        Style::Squoted => filter::filter_squoted_inplace(buf, len, cap),
        Style::Dquoted => filter::filter_dquoted_inplace(buf, len, cap),
        Style::Literal => filter::filter_block_literal_inplace(buf, len, cap, indentation, chomp),
        Style::Folded => filter::filter_block_folded_inplace(buf, len, cap, indentation, chomp),
    }
}

fn exercise_filter(style: Style, src: &[u8], indentation: usize, chomp: Chomp) {
    let full_cap = src.len().saturating_mul(4).saturating_add(64);

    // A short source/destination pass reports its exact requirement. Retry
    // from pristine bytes with that capacity when it is within our budget.
    let mut short_dst = vec![0; src.len() / 3];
    if let Err(FilterError::Capacity { required }) =
        run_filter(style, src, &mut short_dst, indentation, chomp)
        && required <= MAX_OUTPUT
    {
        let mut exact_dst = vec![0; required];
        if let Ok(written) = run_filter(style, src, &mut exact_dst, indentation, chomp) {
            assert_eq!(written, required);
            std::hint::black_box(&exact_dst[..written]);
        }
    }

    // In-place filtering with no slack is the other important undersized path.
    let mut short_buf = src.to_vec();
    if let Err(FilterError::Capacity { required }) = run_filter_inplace(
        style,
        &mut short_buf,
        src.len(),
        src.len(),
        indentation,
        chomp,
    ) && required >= src.len()
        && required <= MAX_OUTPUT
    {
        let mut exact_buf = vec![0; required];
        exact_buf[..src.len()].copy_from_slice(src);
        let _ = std::hint::black_box(run_filter_inplace(
            style,
            &mut exact_buf,
            src.len(),
            required,
            indentation,
            chomp,
        ));
    }

    // With generous capacity both APIs must produce identical bytes.
    let mut dst = vec![0; full_cap];
    let separate = run_filter(style, src, &mut dst, indentation, chomp);
    let mut inplace_buf = vec![0; full_cap];
    inplace_buf[..src.len()].copy_from_slice(src);
    let inplace = run_filter_inplace(
        style,
        &mut inplace_buf,
        src.len(),
        full_cap,
        indentation,
        chomp,
    );
    if let (Ok(separate_len), Ok(inplace_len)) = (separate, inplace) {
        assert_eq!(separate_len, inplace_len);
        assert_eq!(
            &dst[..separate_len],
            &inplace_buf[..inplace_len],
            "source/destination and in-place filters differ"
        );
    }
}

fn write_value<T: ToScalar + Copy>(value: T) {
    let mut empty = [];
    let required = match write_scalar(value, &mut empty) {
        Ok(result) => result.required,
        Err(_) => return,
    };
    if required > 128 {
        return;
    }
    let mut out = [0; 128];
    if let Ok(result) = write_scalar(value, &mut out[..required]) {
        assert!(result.is_complete());
        std::hint::black_box(result.bytes);
    }
}

fn conversions(src: &[u8]) {
    let _ = std::hint::black_box(parse_scalar::<bool>(src));
    let _ = std::hint::black_box(parse_scalar::<i8>(src));
    let _ = std::hint::black_box(parse_scalar::<i16>(src));
    let _ = std::hint::black_box(parse_scalar::<i32>(src));
    let _ = std::hint::black_box(parse_scalar::<i64>(src));
    let _ = std::hint::black_box(parse_scalar::<u8>(src));
    let _ = std::hint::black_box(parse_scalar::<u16>(src));
    let _ = std::hint::black_box(parse_scalar::<u32>(src));
    let _ = std::hint::black_box(parse_scalar::<u64>(src));
    let _ = std::hint::black_box(parse_scalar::<ByteChar>(src));
    let _ = std::hint::black_box(parse_scalar::<f32>(src));
    let _ = std::hint::black_box(parse_scalar::<f64>(src));

    let mut bytes = [0u8; 8];
    for (dst, src) in bytes.iter_mut().zip(src.iter().copied()) {
        *dst = src;
    }
    let bits = u64::from_le_bytes(bytes);
    write_value(bits);
    write_value(bits as i64);
    write_value(bits as u32);
    write_value(bits as i32);
    write_value(bits as u16);
    write_value(bits as i16);
    write_value(bits as u8);
    write_value(bits as i8);
    write_value(bits & 1 != 0);
    write_value(ByteChar(src.first().copied().unwrap_or(0)));
    write_value(f32::from_bits(bits as u32));
    write_value(f64::from_bits(bits));
}

pub fn scalar_filters_conversions(data: &[u8]) {
    let Some(src) = document(data) else {
        return;
    };
    let indentation = usize::from(src.first().copied().unwrap_or(0) & 0x0f);
    let chomp = match src.last().copied().unwrap_or(0) % 3 {
        0 => Chomp::Clip,
        1 => Chomp::Strip,
        _ => Chomp::Keep,
    };
    for style in [
        Style::Plain,
        Style::Squoted,
        Style::Dquoted,
        Style::Literal,
        Style::Folded,
    ] {
        exercise_filter(style, src, indentation, chomp);
    }
    conversions(src);
}
