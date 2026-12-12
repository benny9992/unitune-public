//! Native, offline support for the verified NSP Base table TXT profile.
//!
//! Axes are RPM (384) and gauge manifold pressure (385), both with behavior 1;
//! cells use percent unit 2. Public values are display data. Export authority is
//! the immutable parsed source, including every unchanged numeric token.
//!
//! The browser's one-million-character text limit and 1–32 strictly ascending
//! safe-integer axes are retained. Raw encoded input is additionally bounded at
//! 4,000,003 bytes; edit spellings at 4,096 bytes. These bounds do not restrict
//! native integer-token spelling within an otherwise valid source document.

use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, ops::Range};

const MAX_SOURCE_BYTES: usize = 4_000_003;
const MAX_TEXT_BYTES: usize = 1_000_000;
const MAX_DECIMAL_BYTES: usize = 4_096;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

#[derive(Debug, Clone)]
struct CellToken {
    span: Range<usize>,
    raw: u16,
}

#[derive(Debug, Clone)]
pub struct TxtDocument {
    pub rpm_axis: Vec<String>,
    pub load_axis: Vec<String>,
    /// File orientation: `rows[rpm_index][load_index]`.
    pub rows: Vec<Vec<String>>,
    source: Vec<u8>,
    source_hash: String,
    text: String,
    rpm_count: usize,
    load_count: usize,
    cells: Vec<CellToken>,
}

impl TxtDocument {
    /// Parse only the verified RPM / gauge MAP / percent NSP Base TXT profile.
    /// UTF-8 and BOM-marked UTF-16LE/BE are decoded strictly. Original bytes are
    /// retained unchanged; exports use decoded UTF-8 with LF line endings.
    pub fn parse(source: &[u8]) -> Result<Self, String> {
        let decoded = decode(source)?;
        let text = decoded
            .strip_prefix('\u{feff}')
            .unwrap_or(&decoded)
            .replace("\r\n", "\n");
        if text.len() > MAX_TEXT_BYTES || text.contains(['\r', '\0']) {
            return Err("Choose a plain NSP table TXT with LF or CRLF line endings (maximum 1,000,000 characters).".into());
        }
        let mut cursor = 0;
        consume(
            &text,
            &mut cursor,
            "AxisChannel1: 384\nAxisBehaviour1: 1\nAxisValues1:\t",
        )?;
        let rpm = parse_axis(line(&text, &mut cursor)?)?;
        consume(
            &text,
            &mut cursor,
            "\nAxisChannel2: 385\nAxisBehaviour2: 1\nAxisValues2:\t",
        )?;
        let load = parse_axis(line(&text, &mut cursor)?)?;
        consume(&text, &mut cursor, "\nTableUnits: 2\n\nCellValues:\n\n")?;
        if rpm[0] < 0 {
            return Err("RPM values must be nonnegative.".into());
        }
        let grid = text[cursor..].trim_end_matches('\n');
        let grid_rows: Vec<_> = grid.split('\n').collect();
        if grid_rows.len() != rpm.len() {
            return Err("The grid dimensions do not match both axes.".into());
        }
        let mut rows = Vec::with_capacity(rpm.len());
        let mut cells = Vec::with_capacity(rpm.len() * load.len());
        let mut row_start = cursor;
        for row in grid_rows {
            let tokens: Vec<_> = row.split('\t').collect();
            if tokens.len() != load.len() {
                return Err("The grid dimensions do not match both axes.".into());
            }
            let mut values = Vec::with_capacity(load.len());
            let mut token_start = row_start;
            for token in tokens {
                let raw = parse_cell(token)?;
                cells.push(CellToken {
                    span: token_start..token_start + token.len(),
                    raw,
                });
                values.push(format_tenths(i64::from(raw)));
                token_start += token.len() + 1;
            }
            rows.push(values);
            row_start += row.len() + 1;
        }
        let source_hash = format!("{:x}", Sha256::digest(source));
        Ok(Self {
            rpm_axis: rpm.iter().map(ToString::to_string).collect(),
            load_axis: load
                .iter()
                .map(|value| format_tenths(value - 1_013))
                .collect(),
            rows,
            source: source.to_vec(),
            source_hash,
            text,
            rpm_count: rpm.len(),
            load_count: load.len(),
            cells,
        })
    }

    pub fn source_bytes(&self) -> &[u8] {
        &self.source
    }

    pub fn source_hash(&self) -> &str {
        &self.source_hash
    }

    /// Build a new UTF-8/LF document, changing only native tokens with a changed
    /// quantized value. Sites are `[rpm_index, load_index, 0]`; every site and
    /// value is validated before any output is constructed.
    pub fn build_export(&self, changes: &BTreeMap<[u64; 3], String>) -> Result<Vec<u8>, String> {
        let mut replacements = BTreeMap::new();
        for (site, value) in changes {
            let x = usize::try_from(site[0]).map_err(|_| "TXT cell RPM index is out of range.")?;
            let y = usize::try_from(site[1]).map_err(|_| "TXT cell load index is out of range.")?;
            if x >= self.rpm_count || y >= self.load_count || site[2] != 0 {
                return Err("TXT cell site is outside the parsed two-dimensional table.".into());
            }
            let raw = quantize_tenths(value)?;
            let index = x * self.load_count + y;
            if raw != self.cells[index].raw {
                replacements.insert(index, raw);
            }
        }
        let mut output = String::with_capacity(self.text.len());
        let mut cursor = 0;
        for (index, raw) in replacements {
            let token = &self.cells[index];
            output.push_str(&self.text[cursor..token.span.start]);
            output.push_str(&raw.to_string());
            cursor = token.span.end;
        }
        output.push_str(&self.text[cursor..]);
        Ok(output.into_bytes())
    }
}

/// Quantize a 0–200 percent engineering value to native tenths, half up.
/// Decimal and scientific notation are evaluated exactly, without floating
/// point. The input must be within range *before* rounding, and at most 4,096
/// bytes long, including surrounding whitespace.
pub fn normalize(value: &str) -> Result<String, String> {
    quantize_tenths(value).map(|raw| format_tenths(i64::from(raw)))
}

fn decode(source: &[u8]) -> Result<String, String> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err("TXT encoded source exceeds 4,000,003 bytes.".into());
    }
    let (payload, little_endian) = if let Some(payload) = source.strip_prefix(&[0xff, 0xfe]) {
        (payload, Some(true))
    } else if let Some(payload) = source.strip_prefix(&[0xfe, 0xff]) {
        (payload, Some(false))
    } else {
        (
            source.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(source),
            None,
        )
    };
    if let Some(little_endian) = little_endian {
        if payload.len() % 2 != 0 {
            return Err("TXT contains an incomplete UTF-16 code unit.".into());
        }
        let units: Vec<_> = payload
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| {
                if little_endian {
                    u16::from_le_bytes(*pair)
                } else {
                    u16::from_be_bytes(*pair)
                }
            })
            .collect();
        String::from_utf16(&units).map_err(|_| "TXT contains invalid UTF-16.".into())
    } else {
        std::str::from_utf8(payload)
            .map(str::to_owned)
            .map_err(|_| "TXT contains invalid UTF-8.".into())
    }
}

fn profile_error() -> String {
    "The TXT does not match the verified NSP Base table layout: RPM / gauge manifold pressure / percent.".into()
}

fn consume(text: &str, cursor: &mut usize, expected: &str) -> Result<(), String> {
    if text[*cursor..].starts_with(expected) {
        *cursor += expected.len();
        Ok(())
    } else {
        Err(profile_error())
    }
}

fn line<'a>(text: &'a str, cursor: &mut usize) -> Result<&'a str, String> {
    let length = text[*cursor..].find('\n').ok_or_else(profile_error)?;
    let start = *cursor;
    *cursor += length + 1;
    Ok(&text[start..start + length])
}

fn parse_axis(value: &str) -> Result<Vec<i64>, String> {
    let tokens: Vec<_> = value.split('\t').collect();
    if tokens.is_empty() || tokens.len() > 32 {
        return Err("Axes must have 1–32 ascending safe-integer points.".into());
    }
    let mut numbers = Vec::with_capacity(tokens.len());
    for token in tokens {
        let (negative, digits) = token
            .strip_prefix('-')
            .map_or((false, token), |digits| (true, digits));
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err("An axis contains a noninteger token.".into());
        }
        let significant = digits.trim_start_matches('0');
        let magnitude = if significant.is_empty() {
            0
        } else if significant.len() <= 16 {
            significant
                .parse::<u64>()
                .map_err(|_| "An axis exceeds the safe-integer range.")?
        } else {
            return Err("An axis exceeds the safe-integer range.".into());
        };
        if magnitude > MAX_SAFE_INTEGER {
            return Err("An axis exceeds the safe-integer range.".into());
        }
        let number = if negative {
            -(magnitude as i64)
        } else {
            magnitude as i64
        };
        if numbers.last().is_some_and(|previous| number <= *previous) {
            return Err("Axes must have 1–32 ascending safe-integer points.".into());
        }
        numbers.push(number);
    }
    Ok(numbers)
}

fn parse_cell(token: &str) -> Result<u16, String> {
    const ERROR: &str = "Base cells must be integer tokens from 0 to 2000 (0–200%).";
    if token.is_empty() || !token.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(ERROR.into());
    }
    let significant = token.trim_start_matches('0');
    if significant.is_empty() {
        return Ok(0);
    }
    if significant.len() > 4 {
        return Err(ERROR.into());
    }
    let raw = significant.parse::<u16>().map_err(|_| ERROR)?;
    if raw > 2_000 {
        Err(ERROR.into())
    } else {
        Ok(raw)
    }
}

fn format_tenths(value: i64) -> String {
    let sign = if value < 0 { "-" } else { "" };
    let magnitude = value.unsigned_abs();
    format!("{sign}{}.{}", magnitude / 10, magnitude % 10)
}

fn quantize_tenths(value: &str) -> Result<u16, String> {
    const ERROR: &str = "Enter a finite decimal percent from 0 to 200 (at most 4,096 bytes).";
    if value.len() > MAX_DECIMAL_BYTES {
        return Err(ERROR.into());
    }
    let bytes = value.trim().as_bytes();
    let mut cursor = 0;
    let negative = match bytes.first() {
        Some(b'-') => {
            cursor = 1;
            true
        }
        Some(b'+') => {
            cursor = 1;
            false
        }
        _ => false,
    };
    let mut digits = Vec::with_capacity(bytes.len());
    while bytes.get(cursor).is_some_and(u8::is_ascii_digit) {
        digits.push(bytes[cursor] - b'0');
        cursor += 1;
    }
    let integer_digits = digits.len() as i64;
    if bytes.get(cursor) == Some(&b'.') {
        cursor += 1;
        while bytes.get(cursor).is_some_and(u8::is_ascii_digit) {
            digits.push(bytes[cursor] - b'0');
            cursor += 1;
        }
    }
    if digits.is_empty() {
        return Err(ERROR.into());
    }
    let mut exponent = 0i64;
    if matches!(bytes.get(cursor), Some(b'e' | b'E')) {
        cursor += 1;
        let exponent_negative = match bytes.get(cursor) {
            Some(b'-') => {
                cursor += 1;
                true
            }
            Some(b'+') => {
                cursor += 1;
                false
            }
            _ => false,
        };
        let start = cursor;
        while bytes.get(cursor).is_some_and(u8::is_ascii_digit) {
            // With at most 4,096 coefficient digits, an exponent outside this
            // bound can only prove overflow or underflow, never change rounding.
            exponent = (exponent * 10 + i64::from(bytes[cursor] - b'0')).min(1_000_000);
            cursor += 1;
        }
        if cursor == start {
            return Err(ERROR.into());
        }
        if exponent_negative {
            exponent = -exponent;
        }
    }
    if cursor != bytes.len() {
        return Err(ERROR.into());
    }
    let leading_zeros = digits.iter().take_while(|digit| **digit == 0).count();
    let significant = &digits[leading_zeros..];
    if significant.is_empty() {
        return Ok(0);
    }
    if negative {
        return Err(ERROR.into());
    }
    let point = integer_digits + exponent - leading_zeros as i64;
    let digit_at = |index: usize| significant.get(index).copied().unwrap_or(0);
    if point > 3
        || (point == 3
            && ([digit_at(0), digit_at(1), digit_at(2)] > [2, 0, 0]
                || ([digit_at(0), digit_at(1), digit_at(2)] == [2, 0, 0]
                    && significant.iter().skip(3).any(|digit| *digit != 0))))
    {
        return Err(ERROR.into());
    }
    let tenths_digits = point + 1;
    if tenths_digits < 0 {
        return Ok(0);
    }
    let mut raw = 0;
    for index in 0..tenths_digits as usize {
        raw = raw * 10 + u16::from(digit_at(index));
    }
    if digit_at(tenths_digits as usize) >= 5 {
        raw += 1;
    }
    Ok(raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    fn table(rpm: &str, load: &str, rows: &str) -> String {
        format!(
            "AxisChannel1: 384\nAxisBehaviour1: 1\nAxisValues1:\t{rpm}\n\nAxisChannel2: 385\nAxisBehaviour2: 1\nAxisValues2:\t{load}\n\nTableUnits: 2\n\nCellValues:\n\n{rows}"
        )
    }

    fn fixture() -> String {
        table(
            "0000\t2000",
            "-1\t1013\t2013",
            "00440\t441\t2000\n0\t1\t1250\n\n",
        )
    }

    #[test]
    fn synthetic_profile_has_exact_engineering_axes_and_file_orientation() {
        let source = fixture();
        let document = TxtDocument::parse(source.as_bytes()).unwrap();
        assert_eq!(document.rpm_axis, ["0", "2000"]);
        assert_eq!(document.load_axis, ["-101.4", "0.0", "100.0"]);
        assert_eq!(document.rows[0], ["44.0", "44.1", "200.0"]);
        assert_eq!(document.rows[1], ["0.0", "0.1", "125.0"]);
        assert_eq!(document.source_bytes(), source.as_bytes());
        assert_eq!(
            document.source_hash(),
            format!("{:x}", Sha256::digest(source.as_bytes()))
        );
    }

    #[test]
    fn exact_decimal_half_up_and_range_precede_rounding() {
        for (input, expected) in [
            ("44.15", "44.2"),
            ("44.149999999999999999999999999999", "44.1"),
            ("0.049999999999999999999999999999", "0.0"),
            ("0.05", "0.1"),
            ("199.999999999999999999999999999999", "200.0"),
            ("200.000", "200.0"),
            ("+00044.15000", "44.2"),
            ("  .15  ", "0.2"),
            ("1.", "1.0"),
            ("2e2", "200.0"),
            ("4415e-2", "44.2"),
            ("1e-99999999999999999999999", "0.0"),
            ("-0e99999999999999999999999", "0.0"),
            ("-0.000", "0.0"),
        ] {
            assert_eq!(normalize(input).unwrap(), expected, "input={input}");
        }
        for input in [
            "200.000000000000000000000000000001",
            "200.01",
            "-0.00000001",
            "-1",
            "1e99999999999999999999999",
            "NaN",
            "inf",
            "1_0",
            "0x10",
            "",
            ".",
            "+",
            "1e",
            "1e+",
            "1e--2",
            "1 0",
            "1,0",
            "١",
            "44.1junk",
        ] {
            assert!(normalize(input).is_err(), "accepted {input:?}");
        }
    }

    #[test]
    fn changed_cells_only_replace_their_original_tokens() {
        let source = fixture();
        let document = TxtDocument::parse(source.as_bytes()).unwrap();
        let changes = BTreeMap::from([([0, 0, 0], "44.04".into()), ([1, 1, 0], "44.15".into())]);
        let expected = source.replace("\n0\t1\t1250\n", "\n0\t442\t1250\n");
        assert_eq!(
            document.build_export(&changes).unwrap(),
            expected.as_bytes()
        );
        assert_eq!(document.source_bytes(), source.as_bytes());
        let reread = TxtDocument::parse(&document.build_export(&changes).unwrap()).unwrap();
        assert_eq!(reread.rows[1][1], "44.2");
        assert_eq!(reread.rows[0][0], "44.0");
    }

    #[test]
    fn invalid_sites_and_invalid_values_are_atomic_errors() {
        let source = fixture();
        let document = TxtDocument::parse(source.as_bytes()).unwrap();
        for site in [[2, 0, 0], [0, 3, 0], [0, 0, 1], [u64::MAX, 0, 0]] {
            assert!(
                document
                    .build_export(&BTreeMap::from([(site, "1".into())]))
                    .is_err()
            );
        }
        let changes = BTreeMap::from([([0, 0, 0], "10.0".into()), ([1, 1, 0], "201".into())]);
        assert!(document.build_export(&changes).is_err());
        assert_eq!(
            document.build_export(&BTreeMap::new()).unwrap(),
            source.as_bytes()
        );
        assert_eq!(document.source_bytes(), source.as_bytes());
    }

    #[test]
    fn presentation_changes_cannot_rebind_source_or_export_shape() {
        let source = fixture();
        let mut document = TxtDocument::parse(source.as_bytes()).unwrap();
        document.rpm_axis.clear();
        document.load_axis = vec!["invented".into()];
        document.rows.clear();
        let output = document
            .build_export(&BTreeMap::from([([1, 2, 0], "12.3".into())]))
            .unwrap();
        assert_eq!(output, source.replace("\t1250\n", "\t123\n").as_bytes());
        assert_eq!(document.source_bytes(), source.as_bytes());
    }

    #[test]
    fn bom_encodings_and_crlf_export_as_utf8_lf() {
        let lf = fixture();
        let crlf = lf.replace('\n', "\r\n");
        let mut utf8 = vec![0xef, 0xbb, 0xbf];
        utf8.extend_from_slice(crlf.as_bytes());
        let mut le = vec![0xff, 0xfe];
        let mut be = vec![0xfe, 0xff];
        for unit in crlf.encode_utf16() {
            le.extend_from_slice(&unit.to_le_bytes());
            be.extend_from_slice(&unit.to_be_bytes());
        }
        for original in [utf8, le, be, lf.as_bytes().to_vec()] {
            let document = TxtDocument::parse(&original).unwrap();
            assert_eq!(document.source_bytes(), original);
            assert_eq!(
                document.source_hash(),
                format!("{:x}", Sha256::digest(&original))
            );
            assert_eq!(
                document.build_export(&BTreeMap::new()).unwrap(),
                lf.as_bytes()
            );
        }
        let no_final_lf = lf.trim_end_matches('\n');
        assert_eq!(
            TxtDocument::parse(no_final_lf.as_bytes())
                .unwrap()
                .build_export(&BTreeMap::new())
                .unwrap(),
            no_final_lf.as_bytes()
        );
    }

    #[test]
    fn malformed_encodings_and_non_plain_text_are_rejected() {
        for bad in [
            vec![0xff],
            vec![0xff, 0xfe, 0],
            vec![0xfe, 0xff, 0],
            vec![0xff, 0xfe, 0, 0xd8],
            vec![0xc0, 0xaf],
        ] {
            assert!(TxtDocument::parse(&bad).is_err());
        }
        for bad in [
            fixture().replace("\n", "\r"),
            fixture().replace("00440", "44\0"),
            format!("{}extra\n", fixture()),
        ] {
            assert!(TxtDocument::parse(bad.as_bytes()).is_err());
        }
    }

    #[test]
    fn exact_profile_header_is_required() {
        let source = fixture();
        for (from, to) in [
            ("AxisChannel1: 384", "AxisChannel1: 385"),
            ("AxisChannel2: 385", "AxisChannel2: 224"),
            ("AxisBehaviour1: 1", "AxisBehaviour1: 0"),
            ("AxisBehaviour2: 1", "AxisBehaviour2: 0"),
            ("TableUnits: 2", "TableUnits: 6"),
            ("CellValues:\n\n", "CellValues:\n"),
            ("AxisValues1:\t", "AxisValues1: "),
        ] {
            assert!(
                TxtDocument::parse(source.replace(from, to).as_bytes()).is_err(),
                "accepted {to}"
            );
        }
    }

    #[test]
    fn axes_require_ascending_safe_integers_and_nonnegative_rpm() {
        for rpm in [
            "",
            "-1",
            "1\t1",
            "2\t1",
            "1.0",
            "+1",
            "1e2",
            "9007199254740992",
        ] {
            let rows = vec!["0"; rpm.split('\t').count()].join("\n");
            assert!(
                TxtDocument::parse(table(rpm, "1013", &rows).as_bytes()).is_err(),
                "accepted RPM {rpm:?}"
            );
        }
        for load in [
            "",
            "1013\t1013",
            "1014\t1013",
            "-9007199254740992",
            "1.0",
            "+1",
        ] {
            let row = vec!["0"; load.split('\t').count()].join("\t");
            assert!(
                TxtDocument::parse(table("0", load, &row).as_bytes()).is_err(),
                "accepted load {load:?}"
            );
        }
        let extreme = table("-0", "-9007199254740991\t9007199254740991", "0\t2000");
        let document = TxtDocument::parse(extreme.as_bytes()).unwrap();
        assert_eq!(document.rpm_axis, ["0"]);
        assert_eq!(
            document.load_axis,
            ["-900719925474200.4", "900719925473997.8"]
        );
    }

    #[test]
    fn shape_and_integer_cell_bounds_are_strict() {
        for rows in [
            "0",
            "0\t1\t2",
            "0\t1\n0\t1",
            "0\t2001",
            "0\t-1",
            "0\t+1",
            "0\t1.0",
            "0\t1 ",
            "\t1",
            "0\t1\n\n\t",
        ] {
            assert!(
                TxtDocument::parse(table("0", "1013\t2013", rows).as_bytes()).is_err(),
                "accepted rows {rows:?}"
            );
        }
        let axis32 = (0..32)
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("\t");
        let row32 = vec!["2000"; 32].join("\t");
        let rows32 = vec![row32; 32].join("\n");
        assert_eq!(
            TxtDocument::parse(table(&axis32, &axis32, &rows32).as_bytes())
                .unwrap()
                .rows
                .len(),
            32
        );
        assert!(
            TxtDocument::parse(
                table(&format!("{axis32}\t32"), "1013", &vec!["0"; 33].join("\n")).as_bytes()
            )
            .is_err()
        );
    }

    #[test]
    fn long_zero_tokens_are_accepted_but_input_work_is_bounded() {
        let zeros = "0".repeat(10_000);
        let source = table(&zeros, &format!("{zeros}1013"), &format!("{zeros}440"));
        let document = TxtDocument::parse(source.as_bytes()).unwrap();
        assert_eq!(document.rows[0][0], "44.0");
        assert_eq!(
            document
                .build_export(&BTreeMap::from([([0, 0, 0], "44.0".into())]))
                .unwrap(),
            source.as_bytes()
        );
        assert!(TxtDocument::parse(table("0", "1013", &"0".repeat(1_000_001)).as_bytes()).is_err());
        assert!(normalize(&"0".repeat(4097)).is_err());
    }
}
