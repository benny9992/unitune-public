//! Exact nonnegative candump decimal elapsed time; bounded by the reader line limit.
use super::*;
fn trim(digits: &mut Vec<u8>) {
    let first = digits
        .iter()
        .position(|d| *d != 0)
        .unwrap_or(digits.len() - 1);
    digits.drain(..first);
}
fn scaled(time: &crate::log::can::CanTimestamp, width: usize) -> Vec<u8> {
    let mut digits = time
        .whole
        .bytes()
        .chain(time.fractional.bytes())
        .map(|d| d - b'0')
        .collect::<Vec<_>>();
    digits.resize(digits.len() + width - time.fractional.len(), 0);
    trim(&mut digits);
    digits
}
pub(super) fn reached(
    capture: &CanTuningCapture,
    start: usize,
    end: usize,
    tenths: u8,
) -> Result<bool, CaptureError> {
    let a = capture.frame(start)?;
    let b = capture.frame(end)?;
    if b.time.compare_coordinate(&a.time) == std::cmp::Ordering::Less {
        return Err(error(
            "CAN_TIME_BACKWARDS",
            "Residence frame time moved backwards.",
        ));
    }
    if tenths == 0 {
        return Ok(true);
    }
    let width = a.time.fractional.len().max(b.time.fractional.len()).max(1);
    let a = scaled(&a.time, width);
    let b = scaled(&b.time, width);
    let mut threshold = vec![tenths];
    threshold.resize(width, 0);
    let mut total = Vec::new();
    let mut carry = 0;
    for index in 0..a.len().max(threshold.len()) {
        let next = a.len().checked_sub(index + 1).map_or(0, |i| a[i])
            + threshold
                .len()
                .checked_sub(index + 1)
                .map_or(0, |i| threshold[i])
            + carry;
        total.push(next % 10);
        carry = next / 10;
    }
    if carry != 0 {
        total.push(carry)
    }
    total.reverse();
    Ok(b.len().cmp(&total.len()).then_with(|| b.cmp(&total)) != std::cmp::Ordering::Less)
}
