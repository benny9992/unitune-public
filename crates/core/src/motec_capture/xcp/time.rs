//! Exact packet arrival coordinates. These are not ECU acquisition times.
use super::*;
use crate::log::pcap::{CaptureResolution, CaptureTimestamp};
use std::cmp::Ordering;
#[derive(Debug, Clone)]
pub struct PacketTime(CaptureTimestamp);
impl PacketTime {
    pub fn from_timestamp(source: &CaptureTimestamp) -> Result<Self, CaptureError> {
        let exponent = match source.resolution {
            CaptureResolution::Decimal(e) | CaptureResolution::Binary(e) => e,
        };
        if exponent > 127 {
            return Err(error(
                "TUNING_PCAP_TIME",
                "The packet clock resolution exceeds its native127-bit metadata range.",
            ));
        }
        Ok(Self(source.clone()))
    }
    pub fn source(&self) -> &CaptureTimestamp {
        &self.0
    }
    pub fn compare_coordinate(&self, other: &Self) -> Ordering {
        if self.0.resolution == other.0.resolution
            && self.0.offset_seconds == other.0.offset_seconds
        {
            return self.0.ticks.cmp(&other.0.ticks);
        }
        compare(&decimal(&self.0), &decimal(&other.0))
    }
    pub fn canonical_fraction(&self) -> String {
        let value = decimal(&self.0);
        let mut digits = text(&value.digits);
        let (whole, fraction) = if value.exponent >= 0 {
            digits.push_str(&"0".repeat(value.exponent as usize));
            (digits, String::new())
        } else {
            let width = (-value.exponent) as usize;
            if digits.len() <= width {
                digits.insert_str(0, &"0".repeat(width + 1 - digits.len()));
            }
            let fraction = digits.split_off(digits.len() - width);
            (digits, fraction)
        };
        let fraction = super::super::clock::canonical_unsigned_parts(&whole, &fraction)
            .expect("Bounded native packet decimal");
        if value.sign < 0 && fraction != "0" {
            format!("-{fraction}")
        } else {
            fraction
        }
    }
    pub fn reached(&self, end: &Self, tenths: u8) -> Result<bool, CaptureError> {
        if tenths > 8 {
            return Err(error(
                "TUNING_CELL_DURATION",
                "Choose0.0through0.8seconds in0.1steps.",
            ));
        }
        let threshold = add(&decimal(&self.0), &Decimal::new(1, vec![tenths], -1));
        Ok(compare(&decimal(&end.0), &threshold) != Ordering::Less)
    }
    pub fn span_seconds(&self, end: &Self) -> Option<f64> {
        if self.compare_coordinate(end) == Ordering::Greater {
            return None;
        }
        let mut start = decimal(&self.0);
        start.sign = -start.sign;
        let value = add(&decimal(&end.0), &start);
        let scalar = format!(
            "{}{}e{}",
            if value.sign < 0 { "-" } else { "" },
            text(&value.digits),
            value.exponent
        )
        .parse::<f64>()
        .ok()?;
        scalar.is_finite().then_some(scalar)
    }
}
#[derive(Clone)]
struct Decimal {
    sign: i8,
    digits: Vec<u8>,
    exponent: i32,
}
impl Decimal {
    fn new(sign: i8, mut digits: Vec<u8>, mut exponent: i32) -> Self {
        let Some(first) = digits.iter().position(|d| *d != 0) else {
            return Self {
                sign: 0,
                digits: vec![0],
                exponent: 0,
            };
        };
        digits.drain(..first);
        while digits.last() == Some(&0) {
            digits.pop();
            exponent += 1;
        }
        Self {
            sign,
            digits,
            exponent,
        }
    }
}
fn text(digits: &[u8]) -> String {
    digits.iter().map(|d| char::from(b'0' + *d)).collect()
}
fn decimal(source: &CaptureTimestamp) -> Decimal {
    let mut digits = source
        .ticks
        .to_string()
        .bytes()
        .map(|d| d - b'0')
        .collect::<Vec<_>>();
    let exponent = match source.resolution {
        CaptureResolution::Decimal(e) => e,
        CaptureResolution::Binary(e) => {
            for _ in 0..e {
                let mut carry = 0;
                for digit in digits.iter_mut().rev() {
                    let n = *digit * 5 + carry;
                    *digit = n % 10;
                    carry = n / 10;
                }
                if carry != 0 {
                    digits.insert(0, carry);
                }
            }
            e
        }
    };
    let ticks = Decimal::new(1, digits, -i32::from(exponent));
    let offset = Decimal::new(
        if source.offset_seconds < 0 { -1 } else { 1 },
        source
            .offset_seconds
            .unsigned_abs()
            .to_string()
            .bytes()
            .map(|d| d - b'0')
            .collect(),
        0,
    );
    add(&ticks, &offset)
}
fn scaled(value: &Decimal, exponent: i32) -> Vec<u8> {
    if value.sign == 0 {
        return vec![0];
    }
    let mut digits = value.digits.clone();
    digits.resize(digits.len() + (value.exponent - exponent) as usize, 0);
    digits
}
fn magnitude(a: &[u8], b: &[u8]) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}
fn compare(a: &Decimal, b: &Decimal) -> Ordering {
    let sign = a.sign.cmp(&b.sign);
    if sign != Ordering::Equal {
        return sign;
    }
    if a.sign == 0 {
        return Ordering::Equal;
    }
    let exponent = a.exponent.min(b.exponent);
    let order = magnitude(&scaled(a, exponent), &scaled(b, exponent));
    if a.sign < 0 { order.reverse() } else { order }
}
fn subtract(a: &[u8], b: &[u8]) -> Vec<u8> {
    let mut result = Vec::new();
    let mut borrow = 0i16;
    for i in 0..a.len() {
        let n = i16::from(a[a.len() - i - 1])
            - borrow
            - b.len().checked_sub(i + 1).map_or(0, |i| i16::from(b[i]));
        result.push(if n < 0 { (n + 10) as u8 } else { n as u8 });
        borrow = i16::from(n < 0);
    }
    result.reverse();
    result
}
fn add(a: &Decimal, b: &Decimal) -> Decimal {
    if a.sign == 0 {
        return b.clone();
    }
    if b.sign == 0 {
        return a.clone();
    }
    let exponent = a.exponent.min(b.exponent);
    let left = scaled(a, exponent);
    let right = scaled(b, exponent);
    if a.sign != b.sign {
        return match magnitude(&left, &right) {
            Ordering::Less => Decimal::new(b.sign, subtract(&right, &left), exponent),
            Ordering::Equal => Decimal::new(0, vec![0], 0),
            Ordering::Greater => Decimal::new(a.sign, subtract(&left, &right), exponent),
        };
    }
    let mut digits = Vec::new();
    let mut carry = 0;
    for index in 0..left.len().max(right.len()) {
        let n = left.len().checked_sub(index + 1).map_or(0, |i| left[i])
            + right.len().checked_sub(index + 1).map_or(0, |i| right[i])
            + carry;
        digits.push(n % 10);
        carry = n / 10;
    }
    if carry != 0 {
        digits.push(carry);
    }
    digits.reverse();
    Decimal::new(a.sign, digits, exponent)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn time(ticks: u64, resolution: CaptureResolution, offset_seconds: i64) -> PacketTime {
        PacketTime::from_timestamp(&CaptureTimestamp {
            ticks,
            resolution,
            offset_seconds,
        })
        .unwrap()
    }
    #[test]
    fn exact_packet_clocks_preserve_negative_offsets_binary_resolution_and_subfloat_residence() {
        let a = time(1, CaptureResolution::Decimal(18), -1);
        let b = time(100000000000000001, CaptureResolution::Decimal(18), -1);
        assert_eq!(a.compare_coordinate(&b), Ordering::Less);
        assert_eq!(
            a.canonical_fraction(),
            "-999999999999999999/1000000000000000000"
        );
        assert!(a.reached(&b, 1).unwrap());
        assert_eq!(a.span_seconds(&b), Some(0.1));
        let binary = time(1, CaptureResolution::Binary(3), 0);
        let decimal = time(125, CaptureResolution::Decimal(3), 0);
        assert_eq!(binary.compare_coordinate(&decimal), Ordering::Equal);
        assert_eq!(binary.canonical_fraction(), "1/8");
        let tiny = time(1, CaptureResolution::Decimal(127), i64::MAX);
        let later = time(2, CaptureResolution::Decimal(127), i64::MAX);
        assert_eq!(tiny.compare_coordinate(&later), Ordering::Less);
        assert_eq!(tiny.span_seconds(&later), Some(1e-127));
        assert!(!tiny.reached(&later, 1).unwrap());
        assert_eq!(tiny.source().ticks, 1);
        assert!(tiny.reached(&later, 9).is_err());
    }
}
