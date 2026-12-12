//! Exact decimal CSV clock arithmetic; no approximate floating time comparison.
use std::cmp::Ordering;
pub(super) struct Decimal {
    sign: i8,
    digits: Vec<u8>,
    exponent: i32,
}
pub(super) fn decimal(text: &str) -> Option<Decimal> {
    if text.is_empty() || text.len() > 128 {
        return None;
    }
    let bytes = text.as_bytes();
    let negative = bytes[0] == b'-';
    let mut i = usize::from(matches!(bytes[0], b'+' | b'-'));
    let mut digits = Vec::new();
    while bytes.get(i).is_some_and(u8::is_ascii_digit) {
        digits.push(bytes[i] - b'0');
        i += 1;
    }
    let mut fraction = 0i32;
    if bytes.get(i) == Some(&b'.') {
        i += 1;
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            digits.push(bytes[i] - b'0');
            i += 1;
            fraction += 1;
        }
    }
    if digits.is_empty() {
        return None;
    }
    let mut exponent = 0i32;
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        i += 1;
        let start = i;
        if matches!(bytes.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        let first = i;
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        if !(1..=4).contains(&(i - first)) {
            return None;
        }
        exponent = text[start..i].parse().ok()?;
    }
    if i != bytes.len() {
        return None;
    }
    exponent -= fraction;
    if exponent.abs() > 1024 {
        return None;
    }
    let first = digits.iter().position(|digit| *digit != 0);
    let Some(first) = first else {
        return Some(Decimal {
            sign: 0,
            digits: vec![0],
            exponent: 0,
        });
    };
    digits.drain(..first);
    while digits.last() == Some(&0) {
        digits.pop();
        exponent += 1;
    }
    Some(Decimal {
        sign: if negative { -1 } else { 1 },
        digits,
        exponent,
    })
}
pub(super) fn duration_tenths(text: &str) -> Option<u8> {
    let value = decimal(text)?;
    if value.sign == 0 {
        Some(0)
    } else if value.sign == 1
        && value.exponent == -1
        && value.digits.len() == 1
        && value.digits[0] <= 8
    {
        Some(value.digits[0])
    } else {
        None
    }
}
fn scaled(value: &Decimal, exponent: i32) -> Vec<u8> {
    if value.sign == 0 {
        return vec![0];
    }
    let mut digits = value.digits.clone();
    digits.resize(digits.len() + (value.exponent - exponent) as usize, 0);
    digits
}
fn compare(left: &[u8], right: &[u8]) -> Ordering {
    left.len().cmp(&right.len()).then_with(|| left.cmp(right))
}
fn add(left: &[u8], right: &[u8]) -> Vec<u8> {
    let mut result = Vec::new();
    let mut carry = 0;
    for i in 0..left.len().max(right.len()) {
        let a = left.len().checked_sub(i + 1).map_or(0, |index| left[index]);
        let b = right
            .len()
            .checked_sub(i + 1)
            .map_or(0, |index| right[index]);
        let total = a + b + carry;
        result.push(total % 10);
        carry = total / 10;
    }
    if carry != 0 {
        result.push(carry);
    }
    result.reverse();
    result
}
fn subtract(larger: &[u8], smaller: &[u8]) -> Vec<u8> {
    let mut result = Vec::new();
    let mut borrow = 0i16;
    for i in 0..larger.len() {
        let a = i16::from(larger[larger.len() - i - 1]) - borrow;
        let b = smaller
            .len()
            .checked_sub(i + 1)
            .map_or(0, |index| i16::from(smaller[index]));
        let value = a - b;
        result.push(if value < 0 {
            (value + 10) as u8
        } else {
            value as u8
        });
        borrow = i16::from(value < 0);
    }
    while result.len() > 1 && result.last() == Some(&0) {
        result.pop();
    }
    result.reverse();
    result
}
fn divide_small(
    digits: &[u8],
    divisor: u16,
    cancelled: &dyn Fn() -> bool,
) -> Result<(Vec<u8>, u16), ()> {
    let mut quotient = Vec::new();
    let mut remainder = 0;
    for (index, digit) in digits.iter().enumerate() {
        if index.is_multiple_of(512) && cancelled() {
            return Err(());
        }
        let total = remainder * 10 + u16::from(*digit);
        let next = (total / divisor) as u8;
        if !quotient.is_empty() || next != 0 {
            quotient.push(next);
        }
        remainder = total % divisor;
    }
    if quotient.is_empty() {
        quotient.push(0)
    }
    Ok((quotient, remainder))
}
fn multiply_small(
    digits: &mut Vec<u8>,
    factor: u16,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), ()> {
    let mut carry = 0;
    for (index, digit) in digits.iter_mut().rev().enumerate() {
        if index.is_multiple_of(512) && cancelled() {
            return Err(());
        }
        let total = u16::from(*digit) * factor + carry;
        *digit = (total % 10) as u8;
        carry = total / 10;
    }
    while carry != 0 {
        digits.insert(0, (carry % 10) as u8);
        carry /= 10;
    }
    Ok(())
}
fn digits_text(digits: &[u8]) -> String {
    digits
        .iter()
        .map(|digit| char::from(b'0' + digit))
        .collect()
}
pub(super) fn canonical_fraction(text: &str) -> Option<String> {
    let value = decimal(text)?;
    canonical_value_with(value, &|| false).ok()
}
fn canonical_value_with(value: Decimal, cancelled: &dyn Fn() -> bool) -> Result<String, ()> {
    if cancelled() {
        return Err(());
    }
    if value.sign == 0 {
        return Ok("0".into());
    }
    let negative = if value.sign < 0 { "-" } else { "" };
    if value.exponent >= 0 {
        let mut digits = value.digits;
        digits.resize(digits.len() + value.exponent as usize, 0);
        return Ok(format!("{negative}{}", digits_text(&digits)));
    }
    let power = (-value.exponent) as usize;
    let mut numerator = value.digits;
    let (mut twos, mut fives) = (power, power);
    while twos > 0 {
        if cancelled() {
            return Err(());
        }
        let (q, r) = divide_small(&numerator, 2, cancelled)?;
        if r != 0 {
            break;
        }
        numerator = q;
        twos -= 1;
    }
    while fives > 0 {
        if cancelled() {
            return Err(());
        }
        let (q, r) = divide_small(&numerator, 5, cancelled)?;
        if r != 0 {
            break;
        }
        numerator = q;
        fives -= 1;
    }
    let mut denominator = vec![1];
    for _ in 0..twos {
        if cancelled() {
            return Err(());
        }
        multiply_small(&mut denominator, 2, cancelled)?;
    }
    for _ in 0..fives {
        if cancelled() {
            return Err(());
        }
        multiply_small(&mut denominator, 5, cancelled)?;
    }
    if cancelled() {
        return Err(());
    }
    if denominator == [1] {
        Ok(format!("{negative}{}", digits_text(&numerator)))
    } else {
        Ok(format!(
            "{negative}{}/{}",
            digits_text(&numerator),
            digits_text(&denominator)
        ))
    }
}
pub(super) fn span_f64(start: &str, end: &str) -> Option<f64> {
    let start = decimal(start)?;
    let end = decimal(end)?;
    span_values(start, end)
}
fn unsigned_parts(whole: &str, fractional: &str) -> Option<Decimal> {
    // The candump reader already bounds each complete source line to 65536
    // bytes. This separate entry point retains its grammar and precision;
    // the CSV scalar's 128-character grammar must not truncate CAN clocks.
    if whole.is_empty()
        || whole.len().saturating_add(fractional.len()) > 65536
        || !whole
            .bytes()
            .chain(fractional.bytes())
            .all(|d| d.is_ascii_digit())
    {
        return None;
    }
    let mut digits = whole
        .bytes()
        .chain(fractional.bytes())
        .map(|d| d - b'0')
        .collect::<Vec<_>>();
    let Some(first) = digits.iter().position(|d| *d != 0) else {
        return Some(Decimal {
            sign: 0,
            digits: vec![0],
            exponent: 0,
        });
    };
    digits.drain(..first);
    let mut exponent = -(fractional.len() as i32);
    while digits.last() == Some(&0) {
        digits.pop();
        exponent += 1;
    }
    Some(Decimal {
        sign: 1,
        digits,
        exponent,
    })
}
pub(super) fn canonical_unsigned_parts(whole: &str, fractional: &str) -> Option<String> {
    canonical_unsigned_parts_with(whole, fractional, &|| false)
        .ok()
        .flatten()
}
pub(super) fn canonical_unsigned_parts_with(
    whole: &str,
    fractional: &str,
    cancelled: &dyn Fn() -> bool,
) -> Result<Option<String>, ()> {
    if cancelled() {
        return Err(());
    }
    let Some(value) = unsigned_parts(whole, fractional) else {
        return Ok(None);
    };
    canonical_value_with(value, cancelled).map(Some)
}
pub(super) fn span_unsigned_parts(a: (&str, &str), b: (&str, &str)) -> Option<f64> {
    span_values(unsigned_parts(a.0, a.1)?, unsigned_parts(b.0, b.1)?)
}
fn span_values(start: Decimal, end: Decimal) -> Option<f64> {
    let exponent = start.exponent.min(end.exponent);
    let a = scaled(&start, exponent);
    let b = scaled(&end, exponent);
    let difference = if start.sign < 0 && end.sign >= 0 {
        add(&a, &b)
    } else if start.sign < 0 && end.sign < 0 {
        if compare(&a, &b) == Ordering::Less {
            return None;
        }
        subtract(&a, &b)
    } else {
        if start.sign > end.sign || compare(&b, &a) == Ordering::Less {
            return None;
        }
        subtract(&b, &a)
    };
    let value = format!("{}e{exponent}", digits_text(&difference))
        .parse::<f64>()
        .ok()?;
    value.is_finite().then_some(value)
}
pub(super) fn reached(start: &str, end: &str, tenths: u8) -> Option<bool> {
    if tenths > 8 {
        return None;
    }
    let start = decimal(start)?;
    let end = decimal(end)?;
    let exponent = start.exponent.min(end.exponent).min(-1);
    let a = scaled(&start, exponent);
    let b = scaled(&end, exponent);
    let ordered = start.sign.cmp(&end.sign).then_with(|| {
        if start.sign < 0 {
            compare(&b, &a)
        } else {
            compare(&a, &b)
        }
    });
    if ordered == Ordering::Greater {
        return Some(false);
    }
    let difference = if start.sign < 0 && end.sign >= 0 {
        add(&a, &b)
    } else if start.sign < 0 {
        subtract(&a, &b)
    } else {
        subtract(&b, &a)
    };
    let threshold = if tenths == 0 {
        vec![0]
    } else {
        let mut v = vec![tenths];
        v.resize(1 + (-1 - exponent) as usize, 0);
        v
    };
    Some(compare(&difference, &threshold) != Ordering::Less)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn canonical_long_fraction_obeys_cancellation() {
        let fractional = format!("{}1", "0".repeat(2_047));
        assert_eq!(
            canonical_unsigned_parts_with("0", &fractional, &|| true),
            Err(())
        );
    }
    #[test]
    fn canonical_clock_cancels_inside_reduction_and_denominator_work() {
        use std::cell::Cell;
        let checks = Cell::new(0);
        let cancelled = || {
            checks.set(checks.get() + 1);
            checks.get() == 10
        };
        // This is the maximum unsigned clock precision already supported by
        // the reader. Cancel after entering denominator construction.
        let fractional = format!("{}1", "0".repeat(65_534));
        assert_eq!(
            canonical_unsigned_parts_with("0", &fractional, &cancelled),
            Err(())
        );
        assert_eq!(checks.get(), 10);

        checks.set(0);
        // 2^32 forces repeated exact divisions; cancellation happens before
        // reduction completes, without ever constructing a large denominator.
        let value = Decimal {
            sign: 1,
            digits: b"4294967296".iter().map(|digit| digit - b'0').collect(),
            exponent: -65_535,
        };
        assert_eq!(canonical_value_with(value, &cancelled), Err(()));
        assert_eq!(checks.get(), 10);

        checks.set(0);
        let long = vec![8; 65_536];
        assert!(divide_small(&long, 2, &cancelled).is_err());
        assert_eq!(checks.get(), 10);
        checks.set(0);
        let mut long = long;
        assert_eq!(multiply_small(&mut long, 5, &cancelled), Err(()));
        assert_eq!(checks.get(), 10);
    }
    #[test]
    fn cancellable_clock_preserves_exact_csv_and_can_spellings_and_limits() {
        for (whole, fractional, expected) in [
            ("0", "", "0"),
            ("001", "2500", "5/4"),
            ("10", "125", "81/8"),
            ("0", "00001", "1/100000"),
            ("000", "000", "0"),
            ("17", "", "17"),
        ] {
            assert_eq!(
                canonical_unsigned_parts(whole, fractional).as_deref(),
                Some(expected)
            );
            assert_eq!(
                canonical_unsigned_parts_with(whole, fractional, &|| false)
                    .unwrap()
                    .as_deref(),
                Some(expected)
            );
        }
        for (text, expected) in [
            ("-1.2500", "-5/4"),
            ("1e-3", "1/1000"),
            ("-.125", "-1/8"),
            ("-0", "0"),
        ] {
            assert_eq!(canonical_fraction(text).as_deref(), Some(expected));
        }
        let whole = "1".repeat(65_536);
        assert_eq!(
            canonical_unsigned_parts_with(&whole, "", &|| false).unwrap(),
            Some(whole.clone())
        );
        assert_eq!(
            canonical_unsigned_parts_with(&whole, "1", &|| false).unwrap(),
            None
        );
        assert_eq!(
            canonical_unsigned_parts_with("", "1", &|| false).unwrap(),
            None
        );
        assert_eq!(
            canonical_unsigned_parts_with("1", "e2", &|| false).unwrap(),
            None
        );
    }
    #[test]
    fn exact_decimal_boundaries_and_negative_coordinates() {
        for (start, end, tenths, expected) in [
            ("0", "0.1", 1, true),
            ("1e-1000", "0.1", 1, false),
            ("-0.05", "0.05", 1, true),
            ("-0.05", "0.049999999999999999999999", 1, false),
            ("1e1000", "1.00000000000000000000000000000001e1000", 8, true),
            ("1e1000", "1e1000", 1, false),
            ("0.2", "0.1", 1, false),
        ] {
            assert_eq!(
                reached(start, end, tenths),
                Some(expected),
                "{start} -> {end}"
            );
        }
    }
    #[test]
    fn clock_rejects_unsupported_literals_without_float_fallback() {
        for text in ["NaN", "1/10", "0.0e-1024", "1e10000", " 0", "-", ".e1"] {
            assert_eq!(reached("0", text, 1), None, "{text}");
        }
        assert_eq!(reached("0", "1", 9), None);
    }
}
