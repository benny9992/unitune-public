//! Bounded decimal arithmetic with the legacy surface context: 28 digits, ties to even.
use super::{CaptureError, error};
use std::cmp::Ordering;
#[derive(Clone, Debug)]
pub(super) struct Decimal {
    negative: bool,
    digits: Vec<u8>,
    exponent: i32,
}
fn trim(digits: &mut Vec<u8>) {
    let first = digits
        .iter()
        .position(|d| *d != 0)
        .unwrap_or(digits.len() - 1);
    digits.drain(..first);
}
fn zero(digits: &[u8]) -> bool {
    digits == [0]
}
fn compare(a: &[u8], b: &[u8]) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}
fn add(a: &[u8], b: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut carry = 0;
    for i in 0..a.len().max(b.len()) {
        let total = a.len().checked_sub(i + 1).map_or(0, |p| a[p])
            + b.len().checked_sub(i + 1).map_or(0, |p| b[p])
            + carry;
        out.push(total % 10);
        carry = total / 10;
    }
    if carry != 0 {
        out.push(carry)
    }
    out.reverse();
    out
}
fn sub(a: &[u8], b: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut borrow = 0i16;
    for i in 0..a.len() {
        let difference = i16::from(a[a.len() - i - 1])
            - borrow
            - b.len().checked_sub(i + 1).map_or(0, |p| i16::from(b[p]));
        out.push(if difference < 0 {
            (difference + 10) as u8
        } else {
            difference as u8
        });
        borrow = i16::from(difference < 0);
    }
    out.reverse();
    trim(&mut out);
    out
}
fn divmod(a: &[u8], b: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let mut q = Vec::new();
    let mut rem = vec![0];
    for digit in a {
        rem.push(*digit);
        trim(&mut rem);
        let mut next = 0;
        while compare(&rem, b) != Ordering::Less {
            rem = sub(&rem, b);
            next += 1;
        }
        q.push(next);
    }
    trim(&mut q);
    (q, rem)
}
fn next_digit(rem: &mut Vec<u8>, denominator: &[u8]) -> u8 {
    rem.push(0);
    trim(rem);
    let mut digit = 0;
    while compare(rem, denominator) != Ordering::Less {
        *rem = sub(rem, denominator);
        digit += 1;
    }
    digit
}
fn text(digits: &[u8]) -> String {
    digits.iter().map(|d| char::from(b'0' + d)).collect()
}
impl Decimal {
    pub(super) fn parse(value: &str) -> Result<Self, CaptureError> {
        if super::clock::decimal(value).is_none() {
            return Err(error(
                "TUNING_VALUE",
                "A finite bounded exact decimal value is required.",
            ));
        }
        let negative = value.starts_with('-');
        let value = value.trim_start_matches(['-', '+']);
        let (coefficient, explicit) = value.split_once(['e', 'E']).map_or((value, 0), |(a, b)| {
            (a, b.parse::<i32>().expect("Validated decimal exponent"))
        });
        let fraction = coefficient
            .split_once('.')
            .map_or(0, |(_, b)| b.len() as i32);
        let digits = coefficient
            .bytes()
            .filter(u8::is_ascii_digit)
            .map(|d| d - b'0')
            .collect();
        Ok(Self {
            negative,
            digits,
            exponent: explicit - fraction,
        }
        .normalized())
    }
    fn normalized(mut self) -> Self {
        trim(&mut self.digits);
        if zero(&self.digits) {
            self.negative = false;
            self.exponent = 0;
        } else {
            while self.digits.last() == Some(&0) {
                self.digits.pop();
                self.exponent += 1;
            }
        }
        self
    }
    fn rounded(mut self, sticky: bool) -> Self {
        if self.digits.len() > 28 {
            let first = self.digits[28];
            let up = first > 5
                || (first == 5
                    && (sticky
                        || self.digits[29..].iter().any(|d| *d != 0)
                        || !self.digits[27].is_multiple_of(2)));
            self.exponent += (self.digits.len() - 28) as i32;
            self.digits.truncate(28);
            if up {
                self.digits = add(&self.digits, &[1]);
            }
        }
        self.normalized()
    }
    pub(super) fn integer(value: u32) -> Self {
        Self::parse(&value.to_string()).expect("Bounded integer")
    }
    pub(super) fn plus(&self, other: &Self) -> Self {
        let exponent = self.exponent.min(other.exponent);
        let mut a = self.digits.clone();
        let mut b = other.digits.clone();
        a.resize(a.len() + (self.exponent - exponent) as usize, 0);
        b.resize(b.len() + (other.exponent - exponent) as usize, 0);
        trim(&mut a);
        trim(&mut b);
        let (negative, digits) = if self.negative == other.negative {
            (self.negative, add(&a, &b))
        } else {
            match compare(&a, &b) {
                Ordering::Less => (other.negative, sub(&b, &a)),
                _ => (self.negative, sub(&a, &b)),
            }
        };
        Self {
            negative,
            digits,
            exponent,
        }
        .normalized()
        .rounded(false)
    }
    pub(super) fn minus(&self, other: &Self) -> Self {
        let mut other = other.clone();
        if !zero(&other.digits) {
            other.negative = !other.negative;
        }
        self.plus(&other)
    }
    pub(super) fn times(&self, other: &Self) -> Self {
        let mut raw = vec![0u32; self.digits.len() + other.digits.len()];
        for (i, a) in self.digits.iter().enumerate() {
            for (j, b) in other.digits.iter().enumerate() {
                raw[i + j + 1] += u32::from(*a) * u32::from(*b);
            }
        }
        for i in (1..raw.len()).rev() {
            let carry = raw[i] / 10;
            raw[i] %= 10;
            raw[i - 1] += carry;
        }
        let digits = raw.into_iter().map(|d| d as u8).collect();
        Self {
            negative: self.negative != other.negative,
            digits,
            exponent: self.exponent + other.exponent,
        }
        .normalized()
        .rounded(false)
    }
    pub(super) fn divided(&self, other: &Self) -> Result<Self, CaptureError> {
        if zero(&other.digits) {
            return Err(error(
                "TUNING_SELECTION",
                "A selected native axis span is zero.",
            ));
        }
        if zero(&self.digits) {
            return Ok(Self::integer(0));
        }
        let (integer, mut rem) = divmod(&self.digits, &other.digits);
        let mut digits;
        let order;
        if zero(&integer) {
            let mut leading = 0;
            loop {
                let digit = next_digit(&mut rem, &other.digits);
                if digit != 0 {
                    digits = vec![digit];
                    break;
                }
                leading += 1;
            }
            order = -leading - 1;
        } else {
            order = integer.len() as i32 - 1;
            digits = integer;
        }
        let mut sticky = !zero(&rem);
        if digits.len() > 29 {
            sticky |= digits[29..].iter().any(|d| *d != 0);
            digits.truncate(29);
        } else {
            while digits.len() < 29 {
                digits.push(next_digit(&mut rem, &other.digits));
            }
            sticky = !zero(&rem);
        }
        Ok(Self {
            negative: self.negative != other.negative,
            exponent: self.exponent - other.exponent + order - (digits.len() as i32 - 1),
            digits,
        }
        .rounded(sticky))
    }
    pub(super) fn percent(&self) -> Result<String, CaptureError> {
        let mut digits = self.digits.clone();
        let shift = self.exponent + 1;
        if shift >= 0 {
            digits.resize(digits.len() + shift as usize, 0);
        } else {
            let cut = (-shift) as usize;
            let up = if cut > digits.len() {
                false
            } else {
                digits[digits.len() - cut] >= 5
            };
            if cut >= digits.len() {
                digits = vec![0]
            } else {
                digits.truncate(digits.len() - cut);
            }
            if up {
                digits = add(&digits, &[1]);
            }
        }
        trim(&mut digits);
        if self.negative || zero(&digits) {
            return Err(error(
                "TUNING_VALUE",
                "The resulting percentage must be positive and finite.",
            ));
        }
        if digits.len() < 2 {
            digits.insert(0, 0);
        }
        let at = digits.len() - 1;
        Ok(format!("{}.{}", text(&digits[..at]), text(&digits[at..])))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn context_twenty_eight_rounds_intermediate_division_before_later_operations() {
        let third = Decimal::integer(1).divided(&Decimal::integer(3)).unwrap();
        assert_eq!(text(&third.digits), "3333333333333333333333333333");
        assert_eq!(third.exponent, -28);
        let almost_one = third.times(&Decimal::integer(3));
        assert_eq!(text(&almost_one.digits), "9999999999999999999999999999");
        assert_eq!(almost_one.exponent, -28);
        assert_eq!(Decimal::parse("0.05").unwrap().percent().unwrap(), "0.1");
        let half = Decimal::parse("1.2345678901234567890123456785")
            .unwrap()
            .plus(&Decimal::integer(0));
        assert_eq!(text(&half.digits), "1234567890123456789012345678");
        let up = Decimal::parse("1.2345678901234567890123456795")
            .unwrap()
            .plus(&Decimal::integer(0));
        assert_eq!(text(&up.digits), "123456789012345678901234568");
        assert_eq!(up.exponent, -26);
    }
}
