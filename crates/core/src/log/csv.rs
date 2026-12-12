//! Independent bounded CSV implementation. Nothing here consults a tune, a
//! neighboring file, an installed manufacturer application, or a native clock.
use super::*;
use sha2::{Digest, Sha256};
use std::{
    fs::{File, Metadata},
    io::Read,
};

const CHUNK_BYTES: usize = 64 * 1024;

fn check_cancel(cancelled: &dyn Fn() -> bool) -> Result<(), LogError> {
    if cancelled() {
        Err(error(
            "CSV_CANCELLED",
            None,
            None,
            "CSV import cancelled; no document published",
        ))
    } else {
        Ok(())
    }
}

/// Canonical decimal coefficient and power of ten; independent of binary floats.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Decimal {
    sign: i8,
    digits: String,
    exponent: i32,
}
impl Ord for Decimal {
    fn cmp(&self, other: &Self) -> Ordering {
        let sign = self.sign.cmp(&other.sign);
        if sign != Ordering::Equal || self.sign == 0 {
            return sign;
        }
        let magnitude = (self.digits.len() as i32 + self.exponent)
            .cmp(&(other.digits.len() as i32 + other.exponent))
            .then_with(|| {
                let length = self.digits.len().max(other.digits.len());
                self.digits
                    .bytes()
                    .chain(std::iter::repeat(b'0'))
                    .take(length)
                    .cmp(
                        other
                            .digits
                            .bytes()
                            .chain(std::iter::repeat(b'0'))
                            .take(length),
                    )
            });
        if self.sign < 0 {
            magnitude.reverse()
        } else {
            magnitude
        }
    }
}
impl PartialOrd for Decimal {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

struct DecimalSyntax<'a> {
    negative: bool,
    coefficient: &'a str,
    fraction: usize,
    exponent: &'a str,
}
fn decimal_syntax(text: &str) -> Option<DecimalSyntax<'_>> {
    let bytes = text.as_bytes();
    let mut position = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    let start = position;
    while bytes.get(position).is_some_and(u8::is_ascii_digit) {
        position += 1;
    }
    let integer_digits = position - start;
    let mut fraction = 0;
    if bytes.get(position) == Some(&b'.') {
        position += 1;
        let fraction_start = position;
        while bytes.get(position).is_some_and(u8::is_ascii_digit) {
            position += 1;
        }
        fraction = position - fraction_start;
    }
    if integer_digits + fraction == 0 {
        return None;
    }
    let coefficient = &text[start..position];
    let mut exponent = "0";
    if matches!(bytes.get(position), Some(b'e' | b'E')) {
        position += 1;
        let exponent_start = position;
        if matches!(bytes.get(position), Some(b'+' | b'-')) {
            position += 1;
        }
        let digits_start = position;
        while bytes.get(position).is_some_and(u8::is_ascii_digit) {
            position += 1;
        }
        if position == digits_start {
            return None;
        }
        exponent = &text[exponent_start..position];
    }
    if position != bytes.len() {
        return None;
    }
    Some(DecimalSyntax {
        negative: bytes.first() == Some(&b'-'),
        coefficient,
        fraction,
        exponent,
    })
}

fn timestamp(literal: String, record: usize) -> Result<LogTimestamp, LogError> {
    let invalid = || {
        error(
            "CSV_TIME",
            Some(record),
            Some(0),
            "expected finite decimal timestamp of at most 128 bytes and exponent magnitude 1024; no trimming or coercion",
        )
    };
    if literal.len() > 128 {
        return Err(invalid());
    }
    let syntax = decimal_syntax(&literal).ok_or_else(invalid)?;
    let explicit = syntax.exponent.parse::<i32>().map_err(|_| invalid())?;
    if !(-1024..=1024).contains(&explicit) {
        return Err(invalid());
    }
    let mut exponent = explicit - syntax.fraction as i32;
    if !(-1024..=1024).contains(&exponent) {
        return Err(invalid());
    }
    let mut digits: String = syntax.coefficient.chars().filter(|&ch| ch != '.').collect();
    let first_nonzero = digits.bytes().position(|ch| ch != b'0');
    let sign = if first_nonzero.is_none() {
        0
    } else if syntax.negative {
        -1
    } else {
        1
    };
    if let Some(first) = first_nonzero {
        digits.drain(..first);
        while digits.ends_with('0') {
            digits.pop();
            exponent += 1;
        }
    } else {
        digits.clear();
        exponent = 0;
    }
    let approximate = literal
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && (*n != 0.0 || sign == 0));
    Ok(LogTimestamp {
        literal,
        record,
        approximate,
        exact: Decimal {
            sign,
            digits,
            exponent,
        },
    })
}

fn numeric(literal: &str) -> NumericValue {
    if literal.is_empty() {
        return NumericValue::Blank;
    }
    if [
        "nan",
        "+nan",
        "-nan",
        "inf",
        "+inf",
        "-inf",
        "infinity",
        "+infinity",
        "-infinity",
    ]
    .iter()
    .any(|token| literal.eq_ignore_ascii_case(token))
    {
        return NumericValue::NonFinite;
    }
    let Some(syntax) = decimal_syntax(literal) else {
        return NumericValue::Unsupported;
    };
    let nonzero = syntax
        .coefficient
        .bytes()
        .any(|ch| matches!(ch, b'1'..=b'9'));
    match literal.parse::<f64>() {
        Ok(number) if number.is_finite() && (number != 0.0 || !nonzero) => {
            NumericValue::Finite(number)
        }
        _ => NumericValue::OutOfRange,
    }
}

struct Records<'a> {
    bytes: &'a [u8],
    position: usize,
    number: usize,
    next_check: usize,
    cancelled: &'a dyn Fn() -> bool,
}
impl<'a> Records<'a> {
    fn new(text: &'a str, cancelled: &'a dyn Fn() -> bool) -> Self {
        Self {
            bytes: text.as_bytes(),
            position: 0,
            number: 0,
            next_check: 0,
            cancelled,
        }
    }
    fn next(&mut self) -> Result<Option<(usize, Vec<String>)>, LogError> {
        check_cancel(self.cancelled)?;
        if self.position == self.bytes.len() {
            return Ok(None);
        }
        self.number += 1;
        if self.number > MAX_LOG_OBSERVATIONS + MAX_LOG_PREAMBLE_RECORDS + 4 {
            return Err(error(
                "CSV_LIMIT",
                Some(self.number),
                None,
                "record budget exceeded",
            ));
        }
        // A physical blank outside quotes is an empty logical record.
        if matches!(self.bytes.get(self.position), Some(b'\r' | b'\n')) {
            self.newline();
            return Ok(Some((self.number, Vec::new())));
        }
        let mut fields = Vec::new();
        loop {
            if fields.len() > MAX_LOG_CHANNELS {
                return Err(error(
                    "CSV_LIMIT",
                    Some(self.number),
                    None,
                    "record exceeds 4096 source channels plus Time",
                ));
            }
            let column = fields.len();
            let mut field = Vec::new();
            if self.bytes.get(self.position) == Some(&b'"') {
                self.position += 1;
                loop {
                    self.periodic_cancel()?;
                    let Some(&byte) = self.bytes.get(self.position) else {
                        return Err(self.syntax(column, "unterminated quoted field"));
                    };
                    self.position += 1;
                    if byte == b'"' {
                        if self.bytes.get(self.position) == Some(&b'"') {
                            self.position += 1;
                            self.push(&mut field, b'"', column)?;
                        } else {
                            break;
                        }
                    } else {
                        self.push(&mut field, byte, column)?;
                    }
                }
                if !matches!(
                    self.bytes.get(self.position),
                    None | Some(b',' | b'\r' | b'\n')
                ) {
                    return Err(self.syntax(column, "content follows a closing quote"));
                }
            } else {
                while let Some(&byte) = self.bytes.get(self.position) {
                    self.periodic_cancel()?;
                    if matches!(byte, b',' | b'\r' | b'\n') {
                        break;
                    }
                    if byte == b'"' {
                        return Err(self.syntax(column, "quote inside an unquoted field"));
                    }
                    self.position += 1;
                    self.push(&mut field, byte, column)?;
                }
            }
            // UTF-8 was checked before scanning, and only ASCII syntax was removed.
            fields.push(String::from_utf8(field).expect("validated UTF-8 field"));
            match self.bytes.get(self.position) {
                Some(b',') => {
                    self.position += 1;
                }
                Some(b'\r' | b'\n') => {
                    self.newline();
                    break;
                }
                None => break,
                _ => unreachable!("field scan ends at a delimiter"),
            }
        }
        Ok(Some((self.number, fields)))
    }
    fn newline(&mut self) {
        let cr = self.bytes[self.position] == b'\r';
        self.position += 1;
        if cr && self.bytes.get(self.position) == Some(&b'\n') {
            self.position += 1;
        }
    }
    fn push(&self, field: &mut Vec<u8>, byte: u8, column: usize) -> Result<(), LogError> {
        if field.len() == MAX_LOG_FIELD_BYTES {
            return Err(error(
                "CSV_LIMIT",
                Some(self.number),
                Some(column),
                "decoded field exceeds 64 KiB",
            ));
        }
        field.push(byte);
        Ok(())
    }
    fn periodic_cancel(&mut self) -> Result<(), LogError> {
        if self.position >= self.next_check {
            check_cancel(self.cancelled)?;
            self.next_check = self.position + 4096;
        }
        Ok(())
    }
    fn syntax(&self, column: usize, message: &str) -> LogError {
        error("CSV_SYNTAX", Some(self.number), Some(column), message)
    }
}

fn retain(
    metadata: &mut Vec<LogMetadataRecord>,
    kind: LogMetadataKind,
    record: usize,
    fields: Vec<String>,
) {
    metadata.push(LogMetadataRecord {
        kind,
        record,
        fields: fields.into(),
    });
}

pub(super) fn parse(
    bytes: &[u8],
    name: String,
    cancelled: &dyn Fn() -> bool,
) -> Result<LogDocument, LogError> {
    check_cancel(cancelled)?;
    if bytes.len() > MAX_LOG_BYTES {
        return Err(error("CSV_LIMIT", None, None, "CSV source exceeds 16 MiB"));
    }
    let content = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let text = std::str::from_utf8(content).map_err(|_| {
        error(
            "CSV_ENCODING",
            None,
            None,
            "strict UTF-8 required; no fallback encoding attempted",
        )
    })?;
    if text.contains('\0') {
        return Err(error(
            "CSV_ENCODING",
            None,
            None,
            "NUL is outside the supported text profile",
        ));
    }
    let mut digest = Sha256::new();
    for chunk in bytes.chunks(CHUNK_BYTES) {
        check_cancel(cancelled)?;
        digest.update(chunk);
    }
    let hash = format!("{:x}", digest.finalize());
    let mut records = Records::new(text, cancelled);
    let (number, first) = records
        .next()?
        .ok_or_else(|| error("CSV_FORMAT", None, None, "missing MoTeC format declaration"))?;
    if first.len() < 2 || first[0] != "Format" || first[1] != "MoTeC CSV File" {
        return Err(error(
            "CSV_FORMAT",
            Some(number),
            None,
            "first record must declare Format,MoTeC CSV File",
        ));
    }
    let mut metadata = Vec::new();
    retain(&mut metadata, LogMetadataKind::Preamble, number, first);
    let names = loop {
        let (number, fields) = records
            .next()?
            .ok_or_else(|| error("CSV_HEADER", None, None, "missing Time/channel-name header"))?;
        if fields.first().is_some_and(|field| field == "Time") {
            if fields.len() < 2 {
                return Err(error(
                    "CSV_HEADER",
                    Some(number),
                    None,
                    "at least one source channel is required",
                ));
            }
            retain(
                &mut metadata,
                LogMetadataKind::ChannelNames,
                number,
                fields.clone(),
            );
            break fields;
        }
        if number > MAX_LOG_PREAMBLE_RECORDS {
            return Err(error(
                "CSV_LIMIT",
                Some(number),
                None,
                "preamble exceeds 128 records",
            ));
        }
        if fields.first().is_some_and(|field| field == "Format") {
            return Err(error(
                "CSV_FORMAT",
                Some(number),
                None,
                "second format declaration is ambiguous",
            ));
        }
        retain(&mut metadata, LogMetadataKind::Preamble, number, fields);
    };
    let (units_record, units) = records.next()?.ok_or_else(|| {
        error(
            "CSV_UNITS",
            None,
            None,
            "missing width-matched units record",
        )
    })?;
    if units.len() != names.len() || units[0] != "s" {
        return Err(error(
            "CSV_UNITS",
            Some(units_record),
            None,
            "exactly one unit per source column and literal Time unit s required",
        ));
    }
    retain(
        &mut metadata,
        LogMetadataKind::Units,
        units_record,
        units.clone(),
    );
    let mut times: Vec<LogTimestamp> = Vec::new();
    let mut values: Vec<Vec<LogValue>> = (1..names.len()).map(|_| Vec::new()).collect();
    let mut separators = 0;
    while let Some((number, fields)) = records.next()? {
        let separator = fields.is_empty()
            || (fields.len() == names.len() && fields.iter().all(String::is_empty));
        if times.is_empty() && separator {
            separators += 1;
            if separators > 2 {
                return Err(error(
                    "CSV_HEADER",
                    Some(number),
                    None,
                    "at most two blank records may precede samples",
                ));
            }
            retain(&mut metadata, LogMetadataKind::Separator, number, fields);
            continue;
        }
        if fields.len() != names.len() {
            return Err(error(
                "CSV_ROW_WIDTH",
                Some(number),
                None,
                format!(
                    "expected {} fields, observed {}; none padded or discarded",
                    names.len(),
                    fields.len()
                ),
            ));
        }
        if (times.len() + 1) * values.len() > MAX_LOG_OBSERVATIONS {
            return Err(error(
                "CSV_LIMIT",
                Some(number),
                None,
                "aggregate channel observations exceed 1,000,000; source was not clipped",
            ));
        }
        let mut fields = fields.into_iter();
        let time = timestamp(fields.next().expect("validated row width"), number)?;
        if times.last().is_some_and(|previous| previous >= &time) {
            return Err(error(
                "CSV_TIME",
                Some(number),
                Some(0),
                "exact timestamps must strictly increase; no sorting or segment joining attempted",
            ));
        }
        times.push(time);
        for (target, literal) in values.iter_mut().zip(fields) {
            target.push(LogValue {
                numeric: numeric(&literal),
                literal,
                validity: SourceValidity::Unknown,
            });
        }
    }
    check_cancel(cancelled)?;
    let channels: Vec<LogChannel> = names
        .into_iter()
        .skip(1)
        .zip(units.into_iter().skip(1))
        .zip(values)
        .enumerate()
        .map(|(index, ((name, unit), values))| LogChannel {
            id: format!("csv:{hash}:column:{}", index + 1),
            name,
            unit,
            values: values.into(),
            native: None,
            states: Arc::from([]),
        })
        .collect();
    Ok(LogDocument {
        data: Arc::new(LogData {
            source: bytes.into(),
            name,
            hash,
            metadata: metadata.into(),
            channels: channels.into(),
            times: times.into(),
            native_grid: None,
            details: None,
        }),
    })
}

pub(super) fn changed(before: &Metadata, after: &Metadata) -> bool {
    if before.len() != after.len() || before.modified().ok() != after.modified().ok() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if before.creation_time() != after.creation_time()
            || before.file_attributes() != after.file_attributes()
            || before.last_write_time() != after.last_write_time()
        {
            return true;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if before.dev() != after.dev()
            || before.ino() != after.ino()
            || before.ctime() != after.ctime()
            || before.ctime_nsec() != after.ctime_nsec()
        {
            return true;
        }
    }
    false
}

pub(super) fn load(
    path: &Path,
    cancelled: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<LogDocument, LogError> {
    check_cancel(cancelled)?;
    let io_error = |failure| {
        error(
            "CSV_IO",
            None,
            None,
            format!("could not read selected CSV: {failure}"),
        )
    };
    let mut file = File::open(path).map_err(io_error)?;
    let before = file.metadata().map_err(io_error)?;
    if !before.is_file() {
        return Err(error(
            "CSV_IO",
            None,
            None,
            "selected CSV must be a regular file",
        ));
    }
    if before.len() > MAX_LOG_BYTES as u64 {
        return Err(error(
            "CSV_LIMIT",
            None,
            None,
            "selected CSV exceeds 16 MiB",
        ));
    }
    progress(0, before.len());
    let mut bytes = Vec::with_capacity(before.len() as usize);
    let mut buffer = [0u8; CHUNK_BYTES];
    loop {
        check_cancel(cancelled)?;
        let count = file.read(&mut buffer).map_err(io_error)?;
        if count == 0 {
            break;
        }
        if bytes.len() + count > MAX_LOG_BYTES {
            return Err(error(
                "CSV_LIMIT",
                None,
                None,
                "selected CSV grew beyond 16 MiB",
            ));
        }
        bytes.extend_from_slice(&buffer[..count]);
        progress(bytes.len() as u64, before.len());
    }
    let after = file.metadata().map_err(io_error)?;
    if changed(&before, &after) || bytes.len() as u64 != after.len() {
        return Err(error(
            "CSV_SOURCE_CHANGED",
            None,
            None,
            "selected file changed during capture; no import published",
        ));
    }
    check_cancel(cancelled)?;
    parse(
        &bytes,
        path.file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned(),
        cancelled,
    )
}
