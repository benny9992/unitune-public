//! Explicit legacy project interchange view; never a substitute for native proposal authority.
use super::*;
use serde_json::{Value, json};
pub fn legacy_projected_text(
    bits: u32,
    numerator: u32,
    denominator: u32,
    places: usize,
) -> Result<String, CaptureError> {
    let native = f32::from_bits(bits);
    if !native.is_finite()
        || numerator == 0
        || numerator > 1_000_000
        || denominator == 0
        || denominator > 1_000_000
        || places > 6
    {
        return Err(error(
            "TUNING_CSV_TABLE",
            "Unsupported finite native projection or decimal precision.",
        ));
    }
    let fraction = bits & 0x7fffff;
    let encoded = (bits >> 23) & 255;
    let (mantissa, exponent) = if encoded == 0 {
        (fraction, -149)
    } else {
        (fraction | (1 << 23), encoded as i32 - 127 - 23)
    };
    let mut digits = mantissa
        .to_string()
        .bytes()
        .map(|d| d - b'0')
        .collect::<Vec<_>>();
    let multiply = |digits: &mut Vec<u8>, factor: u64| {
        let mut carry = 0u64;
        for digit in digits.iter_mut().rev() {
            let value = u64::from(*digit) * factor + carry;
            *digit = (value % 10) as u8;
            carry = value / 10;
        }
        while carry > 0 {
            digits.insert(0, (carry % 10) as u8);
            carry /= 10;
        }
    };
    for _ in 0..exponent.unsigned_abs() {
        multiply(&mut digits, if exponent < 0 { 5 } else { 2 });
    }
    multiply(&mut digits, u64::from(numerator));
    let shift = exponent.min(0) + places as i32;
    if shift >= 0 {
        digits.resize(digits.len() + shift as usize, 0);
    }
    let mut quotient = Vec::new();
    let mut remainder = 0u64;
    for digit in digits {
        let value = remainder * 10 + u64::from(digit);
        let next = (value / u64::from(denominator)) as u8;
        if !quotient.is_empty() || next != 0 {
            quotient.push(next);
        }
        remainder = value % u64::from(denominator);
    }
    if quotient.is_empty() {
        quotient.push(0)
    }
    let up = if shift >= 0 {
        remainder * 2 >= u64::from(denominator)
    } else {
        let cut = (-shift) as usize;
        let up = cut <= quotient.len() && quotient[quotient.len() - cut] >= 5;
        if cut >= quotient.len() {
            quotient = vec![0]
        } else {
            quotient.truncate(quotient.len() - cut);
        }
        up
    };
    if up {
        let mut carry = 1;
        for digit in quotient.iter_mut().rev() {
            let value = *digit + carry;
            *digit = value % 10;
            carry = value / 10;
        }
        if carry != 0 {
            quotient.insert(0, carry);
        }
    }
    let negative = native.is_sign_negative() && quotient.iter().any(|d| *d != 0);
    while quotient.len() <= places {
        quotient.insert(0, 0);
    }
    let mut text = quotient
        .iter()
        .map(|d| char::from(b'0' + d))
        .collect::<String>();
    if places > 0 {
        text.insert(text.len() - places, '.');
    }
    if negative {
        text.insert(0, '-');
    }
    Ok(text)
}
pub fn legacy_scientific_text(value: f64) -> Result<String, CaptureError> {
    if !value.is_finite() {
        return Err(error(
            "TUNING_CSV_TABLE",
            "A scientific export value must be finite.",
        ));
    }
    let raw = format!("{value:.17e}");
    let (mantissa, exponent) = raw.split_once('e').expect("Scientific format");
    let exponent = exponent.parse::<i32>().expect("Scientific exponent");
    Ok(format!(
        "{mantissa}e{}{:02}",
        if exponent < 0 { '-' } else { '+' },
        exponent.unsigned_abs()
    ))
}
pub fn legacy_canonical_json(value: &Value) -> Result<Vec<u8>, CaptureError> {
    let mut output = Vec::new();
    legacy_canonical_json_with(value, &|| false, &mut |bytes| {
        let needed = output.len() + bytes.len();
        if needed > output.capacity() {
            let capacity = needed.next_power_of_two().min(MAX_CANONICAL_BYTES);
            output
                .try_reserve_exact(capacity - output.len())
                .map_err(|_| {
                    error(
                        "CSV_LEGACY_DIGEST",
                        "Cannot allocate bounded legacy canonical result.",
                    )
                })?;
        }
        output.extend_from_slice(bytes);
        Ok(())
    })?;
    Ok(output)
}
const MAX_CANONICAL_BYTES: usize = 16 * 1024 * 1024;

/// Emits the existing canonical spelling in pieces of at most 512 bytes.
/// Length and cancellation are checked before each callback; callback failures
/// propagate unchanged. Callers own publication of their candidate output.
pub(super) fn legacy_canonical_json_with(
    value: &Value,
    cancelled: &dyn Fn() -> bool,
    emit: &mut impl FnMut(&[u8]) -> Result<(), CaptureError>,
) -> Result<usize, CaptureError> {
    let mut output = CanonicalOutput {
        emit,
        cancelled,
        len: 0,
    };
    encode(value, &mut output, 0)?;
    Ok(output.len)
}

/// Shares canonical escaping when a caller must charge a borrowed string before
/// retaining its owned JSON value. It has the same independent 16 MiB ceiling.
pub(super) fn legacy_quoted_json_with(
    text: &str,
    cancelled: &dyn Fn() -> bool,
    emit: &mut impl FnMut(&[u8]) -> Result<(), CaptureError>,
) -> Result<usize, CaptureError> {
    let mut output = CanonicalOutput {
        emit,
        cancelled,
        len: 0,
    };
    output.quoted(text)?;
    Ok(output.len)
}

struct CanonicalOutput<'a, F> {
    emit: &'a mut F,
    cancelled: &'a dyn Fn() -> bool,
    len: usize,
}

impl<F: FnMut(&[u8]) -> Result<(), CaptureError>> CanonicalOutput<'_, F> {
    fn check_cancelled(&self) -> Result<(), CaptureError> {
        if (self.cancelled)() {
            return Err(error(
                "TUNING_RETIRED",
                "The legacy canonical result was cancelled.",
            ));
        }
        Ok(())
    }

    fn push(&mut self, bytes: &[u8]) -> Result<(), CaptureError> {
        for bytes in bytes.chunks(512) {
            self.check_cancelled()?;
            let len = self
                .len
                .checked_add(bytes.len())
                .ok_or_else(|| error("CSV_LEGACY_DIGEST", "Legacy canonical length overflow."))?;
            if len > MAX_CANONICAL_BYTES {
                return Err(error(
                    "CSV_LEGACY_DIGEST",
                    "Legacy canonical result exceeds16MiB.",
                ));
            }
            (self.emit)(bytes)?;
            self.len = len;
        }
        Ok(())
    }

    fn quoted(&mut self, text: &str) -> Result<(), CaptureError> {
        self.push(b"\"")?;
        let mut buffer = Vec::with_capacity(512);
        for ch in text.chars() {
            if buffer.len() >= 500 {
                self.push(&buffer)?;
                buffer.clear();
            }
            match ch {
                '"' => buffer.extend_from_slice(b"\\\""),
                '\\' => buffer.extend_from_slice(b"\\\\"),
                '\n' => buffer.extend_from_slice(b"\\n"),
                '\r' => buffer.extend_from_slice(b"\\r"),
                '\t' => buffer.extend_from_slice(b"\\t"),
                '\u{08}' => buffer.extend_from_slice(b"\\b"),
                '\u{0c}' => buffer.extend_from_slice(b"\\f"),
                c if !(' '..='~').contains(&c) => {
                    let mut units = [0_u16; 2];
                    for unit in c.encode_utf16(&mut units) {
                        buffer.extend_from_slice(format!("\\u{unit:04x}").as_bytes());
                    }
                }
                c => buffer.push(c as u8),
            }
        }
        self.push(&buffer)?;
        self.push(b"\"")
    }
}
fn python_float(value: f64) -> Result<String, CaptureError> {
    if !value.is_finite() {
        return Err(error(
            "CSV_LEGACY_DIGEST",
            "Nonfinite values cannot enter a legacy project digest.",
        ));
    }
    if value == 0.0 {
        return Ok(if value.is_sign_negative() {
            "-0.0"
        } else {
            "0.0"
        }
        .into());
    }
    let raw = serde_json::Number::from_f64(value)
        .expect("Finite float")
        .to_string();
    let (negative, text) = raw
        .strip_prefix('-')
        .map_or((false, raw.as_str()), |text| (true, text));
    let (coefficient, explicit) = text
        .split_once(['e', 'E'])
        .map_or((text, 0), |(left, right)| {
            (left, right.parse::<i32>().expect("JSON float exponent"))
        });
    let fraction = coefficient
        .split_once('.')
        .map_or(0, |(_, fraction)| fraction.len() as i32);
    let mut digits = coefficient
        .chars()
        .filter(|ch| ch.is_ascii_digit())
        .collect::<String>();
    let first = digits.find(|c| c != '0').expect("Nonzero finite float");
    digits.drain(..first);
    let mut scale = explicit - fraction;
    while digits.ends_with('0') {
        digits.pop();
        scale += 1;
    }
    let exponent = digits.len() as i32 - 1 + scale;
    let mut result = String::new();
    if negative {
        result.push('-');
    }
    if !(-4..16).contains(&exponent) {
        result.push(digits.as_bytes()[0] as char);
        if digits.len() > 1 {
            result.push('.');
            result.push_str(&digits[1..]);
        }
        result.push('e');
        result.push(if exponent < 0 { '-' } else { '+' });
        result.push_str(&format!("{:02}", exponent.unsigned_abs()));
    } else if scale >= 0 {
        result.push_str(&digits);
        result.extend(std::iter::repeat_n('0', scale as usize));
        result.push_str(".0");
    } else {
        let point = digits.len() as i32 + scale;
        if point > 0 {
            let point = point as usize;
            result.push_str(&digits[..point]);
            result.push('.');
            result.push_str(&digits[point..]);
        } else {
            result.push_str("0.");
            result.extend(std::iter::repeat_n('0', (-point) as usize));
            result.push_str(&digits);
        }
    }
    Ok(result)
}
fn encode<F: FnMut(&[u8]) -> Result<(), CaptureError>>(
    value: &Value,
    output: &mut CanonicalOutput<'_, F>,
    depth: usize,
) -> Result<(), CaptureError> {
    output.check_cancelled()?;
    if depth > 64 {
        return Err(error(
            "CSV_LEGACY_DIGEST",
            "Legacy result nesting exceeds64levels.",
        ));
    }
    match value {
        Value::Null => output.push(b"null")?,
        Value::Bool(value) => output.push(if *value { b"true" } else { b"false" })?,
        Value::Number(number) => {
            if number.is_f64() {
                output.push(python_float(number.as_f64().expect("Float"))?.as_bytes())?;
            } else {
                output.push(number.to_string().as_bytes())?;
            }
        }
        Value::String(text) => output.quoted(text)?,
        Value::Array(values) => {
            output.push(b"[")?;
            for (index, value) in values.iter().enumerate() {
                if index > 0 {
                    output.push(b",")?;
                }
                encode(value, output, depth + 1)?;
            }
            output.push(b"]")?;
        }
        Value::Object(values) => {
            output.push(b"{")?;
            let mut entries = values.iter().collect::<Vec<_>>();
            entries.sort_by_key(|(key, _)| *key);
            for (index, (key, value)) in entries.into_iter().enumerate() {
                if index > 0 {
                    output.push(b",")?;
                }
                output.quoted(key)?;
                output.push(b":")?;
                encode(value, output, depth + 1)?;
            }
            output.push(b"}")?;
        }
    }
    Ok(())
}
pub fn resolve_legacy_csv_bindings(
    log: &LogDocument,
    mapping: &BTreeMap<CsvRole, String>,
) -> Result<BTreeMap<CsvRole, String>, CaptureError> {
    if log.format() != LogFormat::MotecCsv || mapping.len() != 7 {
        return Err(error(
            "TUNING_MAPPING",
            "Exactly seven bound CSV roles are required.",
        ));
    }
    let mut resolved = BTreeMap::new();
    for role in CsvRole::ALL {
        let key = mapping
            .get(&role)
            .ok_or_else(|| error("TUNING_MAPPING", "A CSV role is missing."))?;
        let channel = log
            .channels()
            .iter()
            .find(|channel| channel.id() == key)
            .or_else(|| {
                let column = key.strip_prefix("csv:column:")?.parse::<usize>().ok()?;
                if format!("csv:column:{column}") != *key {
                    return None;
                }
                log.channels().get(column.checked_sub(1)?)
            })
            .ok_or_else(|| {
                error(
                    "TUNING_MAPPING",
                    "The saved column ID does not identify this exact CSV.",
                )
            })?;
        resolved.insert(role, channel.id().to_owned());
    }
    if resolved
        .values()
        .collect::<std::collections::BTreeSet<_>>()
        .len()
        != 7
    {
        return Err(error(
            "TUNING_MAPPING",
            "Saved CSV role IDs must identify distinct columns.",
        ));
    }
    Ok(resolved)
}
impl CsvProposal {
    pub fn legacy_result_view(&self, log: &LogDocument) -> Result<Value, CaptureError> {
        if log.format() != LogFormat::MotecCsv
            || log.source_hash() != self.source.csv_sha256
            || resolve_legacy_csv_bindings(log, &self.request.bindings)? != self.request.bindings
        {
            return Err(error(
                "TUNING_SOURCE_CHANGED",
                "Legacy result view requires the original bound CSV.",
            ));
        }
        let mapping = self
            .request
            .bindings
            .iter()
            .map(|(role, key)| {
                let column = log
                    .channels()
                    .iter()
                    .position(|channel| channel.id() == key)
                    .expect("Bound CSV column")
                    + 1;
                (role.as_str(), format!("csv:column:{column}"))
            })
            .collect::<BTreeMap<_, _>>();
        let cells=self.cells.iter().map(|cell|{
            let before=legacy_projected_text(cell.before_native_bits,100,1,1)?;
            let first=clock::canonical_fraction(&cell.first_time_literal).ok_or_else(||error("CSV_TIME","Invalid exact first CSV coordinate."))?;let last=clock::canonical_fraction(&cell.last_time_literal).ok_or_else(||error("CSV_TIME","Invalid exact last CSV coordinate."))?;let span=clock::span_f64(&cell.first_time_literal,&cell.last_time_literal).ok_or_else(||error("CSV_LEGACY_SPAN","The exact span cannot be represented by the legacy finite float field."))?;
            Ok(json!({"site":cell.site,"count":cell.count,"clamped_count":cell.clamped_count,"before_percent":before,"suggested_percent":cell.suggested_percent,"median_ratio":cell.median_ratio,"normalised_lambda":cell.normalised_lambda,"mixture_aim":cell.mixture_aim,"coolant_temperature":cell.coolant_temperature,"engine_run_time":cell.engine_run_time,"engine_overrun_state":0,"first_seconds_exact":first,"last_seconds_exact":last,"span_seconds":span,"dwell_seconds":null,"observation_age_seconds":null}))
        }).collect::<Result<Vec<_>,CaptureError>>()?;
        Ok(
            // The legacy CSV result omits this top-level key; digest .get()
            // consequently binds null, including when residence is enabled.
            json!({"method":CSV_METHOD,"mapping":mapping,"layer_index":self.request.layer_index,"accepted":self.accepted,"rejected":self.rejected,"minimum_records":MIN_CONTRIBUTING_RECORDS,"minimum_cell_duration_seconds":null,"cells":cells,"insufficient_cells":[],"reasons":self.reasons,"rejection_reasons":null}),
        )
    }
    pub fn legacy_result_digest(&self, log: &LogDocument) -> Result<String, CaptureError> {
        Ok(crate::offline_file::hash(&legacy_canonical_json(
            &self.legacy_result_view(log)?,
        )?))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shared_chunk_emitter_preserves_ascii_unicode_surrogates_and_numeric_bytes() {
        let value = json!({"z":[0.0,-0.0,1.0,1e-7,1e-6,1e-5,1e-4,1e15,1e16,1e23],"a":"\u{00b0}C \u{1f680}\n\t\u{007f}"});
        let expected = b"{\"a\":\"\\u00b0C \\ud83d\\ude80\\n\\t\\u007f\",\"z\":[0.0,-0.0,1.0,1e-07,1e-06,1e-05,0.0001,1000000000000000.0,1e+16,1e+23]}";
        let mut output = Vec::new();
        let length = legacy_canonical_json_with(&value, &|| false, &mut |bytes| {
            assert!(bytes.len() <= 512);
            output.extend_from_slice(bytes);
            Ok(())
        })
        .unwrap();
        assert_eq!(length, expected.len());
        assert_eq!(output, expected);
        assert_eq!(legacy_canonical_json(&value).unwrap(), expected);

        let text = format!("{}\u{1f680}\"\\\r\u{08}\u{0c}", "a".repeat(499));
        let expected = format!("\"{}\\ud83d\\ude80\\\"\\\\\\r\\b\\f\"", "a".repeat(499));
        let mut output = Vec::new();
        let length = legacy_quoted_json_with(&text, &|| false, &mut |bytes| {
            assert!(bytes.len() <= 512);
            output.extend_from_slice(bytes);
            Ok(())
        })
        .unwrap();
        assert_eq!(length, expected.len());
        assert_eq!(output, expected.as_bytes());
    }

    #[test]
    fn shared_chunk_emitter_preserves_sixteen_mib_and_depth_limits() {
        let value = Value::String("a".repeat(MAX_CANONICAL_BYTES - 2));
        let mut observed = 0;
        assert_eq!(
            legacy_canonical_json_with(&value, &|| false, &mut |bytes| {
                observed += bytes.len();
                assert!(observed <= MAX_CANONICAL_BYTES);
                Ok(())
            })
            .unwrap(),
            MAX_CANONICAL_BYTES
        );
        assert_eq!(observed, MAX_CANONICAL_BYTES);
        drop(value);
        let value = Value::String("\u{1f680}".repeat(MAX_CANONICAL_BYTES / 12 + 1));
        let mut observed = 0;
        let error = legacy_canonical_json_with(&value, &|| false, &mut |bytes| {
            assert!(bytes.len() <= 512);
            observed += bytes.len();
            assert!(observed <= MAX_CANONICAL_BYTES);
            Ok(())
        })
        .unwrap_err();
        assert_eq!(error.code, "CSV_LEGACY_DIGEST");
        assert_eq!(
            legacy_canonical_json(&value).unwrap_err().code,
            "CSV_LEGACY_DIGEST"
        );

        let mut value = Value::Null;
        for _ in 0..64 {
            value = Value::Array(vec![value]);
        }
        assert!(legacy_canonical_json(&value).is_ok());
        value = Value::Array(vec![value]);
        assert_eq!(
            legacy_canonical_json(&value).unwrap_err().code,
            "CSV_LEGACY_DIGEST"
        );
    }

    #[test]
    fn shared_chunk_emitter_checks_limit_before_callback_and_propagates_failure() {
        let mut emitted = 0;
        let mut sink = |bytes: &[u8]| {
            emitted += bytes.len();
            Ok(())
        };
        let mut output = CanonicalOutput {
            emit: &mut sink,
            cancelled: &|| false,
            len: MAX_CANONICAL_BYTES - 1,
        };
        assert_eq!(output.push(b"xx").unwrap_err().code, "CSV_LEGACY_DIGEST");
        assert_eq!(emitted, 0);
        let expected = error("TEST_SINK", "Synthetic output failure.");
        assert_eq!(
            legacy_canonical_json_with(
                &json!([1, 2, 3]),
                &|| false,
                &mut |_| Err(expected.clone())
            )
            .unwrap_err(),
            expected
        );
    }

    #[test]
    fn shared_chunk_emitter_cancels_during_long_text_and_collections() {
        use std::cell::Cell;
        for value in [
            Value::String("a".repeat(65_536)),
            json!([0, 1, 2, 3, 4, 5, 6, 7, 8, 9]),
        ] {
            let checks = Cell::new(0);
            let cancelled = || {
                checks.set(checks.get() + 1);
                checks.get() == 8
            };
            let mut emitted = 0;
            let error = legacy_canonical_json_with(&value, &cancelled, &mut |bytes| {
                emitted += bytes.len();
                Ok(())
            })
            .unwrap_err();
            assert_eq!(error.code, "TUNING_RETIRED");
            assert_eq!(checks.get(), 8);
            assert!(emitted <= 8 * 512);
        }
    }
    #[test]
    fn canonical_legacy_floats_and_ascii_strings_follow_python_json_spelling() {
        let value = json!({"z":[0.0,-0.0,1.0,1e-7,1e-6,1e-5,1e-4,1e15,1e16,1e23],"a":"\u{00b0}C \u{1f680}\n\t\u{007f}"});
        assert_eq!(
            String::from_utf8(legacy_canonical_json(&value).unwrap()).unwrap(),
            "{\"a\":\"\\u00b0C \\ud83d\\ude80\\n\\t\\u007f\",\"z\":[0.0,-0.0,1.0,1e-07,1e-06,1e-05,0.0001,1000000000000000.0,1e+16,1e+23]}"
        );
    }
    #[test]
    fn projection_labels_use_exact_native_rational_half_up_and_scientific_export_preserves_precision()
     {
        assert_eq!(
            legacy_projected_text(0.1875f32.to_bits(), 100, 1, 1).unwrap(),
            "18.8"
        );
        assert_eq!(legacy_projected_text(3f32.to_bits(), 1, 6, 0).unwrap(), "1");
        assert_eq!(
            legacy_projected_text(150f32.to_bits(), 1, 1000, 1).unwrap(),
            "0.2"
        );
        assert_eq!(
            legacy_projected_text((-150f32).to_bits(), 1, 1000, 1).unwrap(),
            "-0.2"
        );
        assert_eq!(
            legacy_projected_text((-0f32).to_bits(), 100, 1, 1).unwrap(),
            "0.0"
        );
        assert_eq!(
            legacy_scientific_text(150.0).unwrap(),
            "1.50000000000000000e+02"
        );
        assert_eq!(
            legacy_scientific_text(1.0 / 3.0).unwrap(),
            "3.33333333333333315e-01"
        );
        assert!(legacy_projected_text(f32::NAN.to_bits(), 1, 1, 1).is_err());
    }
}
