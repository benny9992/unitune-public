// Native numeric syntax is deliberately independent of locale and XML entity decoding.
pub(super) fn syntax(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.is_empty() || bytes.len() > 256 {
        return false;
    }
    let mut i = usize::from(matches!(bytes[0], b'+' | b'-'));
    let mut digits = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
        digits += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return false;
    }
    if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
        i += 1;
        if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
            i += 1;
        }
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return false;
        }
    }
    i == bytes.len()
}
pub(super) fn parse(text: &str) -> Option<f32> {
    if !syntax(text) {
        return None;
    }
    let value: f32 = text.parse().ok()?;
    if !value.is_finite() {
        return None;
    }
    if value == 0.0
        && text
            .split(['e', 'E'])
            .next()?
            .bytes()
            .any(|c| matches!(c, b'1'..=b'9'))
    {
        return None;
    }
    Some(value)
}

pub(super) fn canonical(value: f32) -> String {
    let scientific = format!("{value:e}");
    let (mantissa, exponent) = scientific
        .split_once('e')
        .expect("float exponential format");
    let exponent: i32 = exponent.parse().expect("float exponent");
    // .NET's invariant float32 round-trip format uses fixed form for exponents -4 through 8.
    if (-4..9).contains(&exponent) {
        value.to_string()
    } else {
        format!(
            "{mantissa}E{}{:02}",
            if exponent < 0 { '-' } else { '+' },
            exponent.abs()
        )
    }
}
