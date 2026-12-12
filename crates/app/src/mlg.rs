//! MegaSquirt and rusEFI binary logs (`.mlg`), as written by TunerStudio
//! and by the ECU to its SD card. Read from EFI Analytics' published
//! "MLG Binary LogFormat 2.0"; the older version 1 has a shorter header
//! and shorter field definitions.

/// One logged channel and its reading in every record.
pub struct Field {
    pub name: String,
    pub unit: String,
    pub values: Vec<f32>,
}

/// A whole log: when each record was taken, in seconds from the first,
/// and each channel's readings.
pub struct Mlg {
    pub seconds: Vec<f64>,
    pub fields: Vec<Field>,
    /// Markers the tuner dropped: when, and what was typed.
    pub markers: Vec<(f64, String)>,
    /// Records left out because their check byte did not match.
    pub damaged: usize,
    /// The file stops part way through a record.
    pub cut_short: bool,
}

const MAGIC: &[u8] = b"MLVLG\0";
/// One tick of a record's clock, in seconds.
const TICK: f64 = 0.000_01;
const MARKER_TEXT: usize = 50;

#[derive(Clone, Copy)]
enum Kind {
    U08,
    S08,
    U16,
    S16,
    U32,
    S32,
    S64,
    F32,
}

impl Kind {
    fn of(code: u8) -> Option<Self> {
        Some(match code {
            // A set of on/off bits is written 10, 11 and 12 in the document.
            // Real logs carry those as hexadecimal: 16, 17 and 18.
            0 | 10 | 16 => Self::U08,
            1 => Self::S08,
            2 | 11 | 17 => Self::U16,
            3 => Self::S16,
            4 | 12 | 18 => Self::U32,
            5 => Self::S32,
            6 => Self::S64,
            7 => Self::F32,
            _ => return None,
        })
    }

    fn size(self) -> usize {
        match self {
            Self::U08 | Self::S08 => 1,
            Self::U16 | Self::S16 => 2,
            Self::U32 | Self::S32 | Self::F32 => 4,
            Self::S64 => 8,
        }
    }

    fn read(self, bytes: &[u8]) -> f64 {
        match self {
            Self::U08 => f64::from(bytes[0]),
            Self::S08 => f64::from(bytes[0] as i8),
            Self::U16 => f64::from(u16::from_be_bytes([bytes[0], bytes[1]])),
            Self::S16 => f64::from(i16::from_be_bytes([bytes[0], bytes[1]])),
            Self::U32 => f64::from(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])),
            Self::S32 => f64::from(i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])),
            Self::F32 => f64::from(f32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])),
            Self::S64 => {
                let mut eight = [0u8; 8];
                eight.copy_from_slice(&bytes[..8]);
                i64::from_be_bytes(eight) as f64
            }
        }
    }
}

struct Layout {
    kind: Kind,
    /// Shown value = (stored + transform) x scale. A set of on/off bits has
    /// neither and is shown as the number it is stored as.
    scale: f64,
    transform: f64,
}

fn text(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_owned()
}

fn u16_at(bytes: &[u8], at: usize) -> Option<usize> {
    Some(usize::from(u16::from_be_bytes([
        *bytes.get(at)?,
        *bytes.get(at + 1)?,
    ])))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<usize> {
    let four = bytes.get(at..at + 4)?;
    Some(u32::from_be_bytes([four[0], four[1], four[2], four[3]]) as usize)
}

pub fn is_mlg(bytes: &[u8]) -> bool {
    bytes.starts_with(MAGIC)
}

pub fn read(bytes: &[u8]) -> Result<Mlg, String> {
    let short = || "This log stops before its list of channels ends.".to_owned();
    if !is_mlg(bytes) {
        return Err("This is not a MegaSquirt binary log: it does not begin with MLVLG.".into());
    }
    let version = u16_at(bytes, 6).ok_or_else(short)?;
    // Where the data begins, how long a record is, how many channels, where
    // their definitions start and how long each is.
    let (data_begin, record_length, count, first, each) = match version {
        1 => (
            u32_at(bytes, 14).ok_or_else(short)?,
            u16_at(bytes, 18).ok_or_else(short)?,
            u16_at(bytes, 20).ok_or_else(short)?,
            22,
            55,
        ),
        2 => (
            u32_at(bytes, 16).ok_or_else(short)?,
            u16_at(bytes, 20).ok_or_else(short)?,
            u16_at(bytes, 22).ok_or_else(short)?,
            24,
            89,
        ),
        other => {
            return Err(format!(
                "This log is format version {other}; versions 1 and 2 can be read."
            ));
        }
    };
    let mut layouts = Vec::with_capacity(count);
    let mut fields = Vec::with_capacity(count);
    for index in 0..count {
        let at = first + index * each;
        let definition = bytes.get(at..at + each).ok_or_else(short)?;
        let code = definition[0];
        let kind = Kind::of(code).ok_or_else(|| {
            format!(
                "Channel {} of this log is of a kind ({code}) that is not known.",
                index + 1
            )
        })?;
        let bits = code >= 10;
        let float = |from: usize| {
            f64::from(f32::from_be_bytes([
                definition[from],
                definition[from + 1],
                definition[from + 2],
                definition[from + 3],
            ]))
        };
        layouts.push(Layout {
            kind,
            scale: if bits { 1.0 } else { float(46) },
            transform: if bits { 0.0 } else { float(50) },
        });
        let name = text(&definition[1..35]);
        fields.push(Field {
            // A set of bits may carry no name of its own.
            name: if name.is_empty() {
                format!("Bits {}", index + 1)
            } else {
                name
            },
            unit: text(&definition[35..45]),
            values: Vec::new(),
        });
    }
    let stored: usize = layouts.iter().map(|layout| layout.kind.size()).sum();
    if stored != record_length {
        return Err(format!(
            "This log says a record is {record_length} bytes, but its channels add up to {stored}."
        ));
    }
    let mut log = Mlg {
        seconds: Vec::new(),
        fields,
        markers: Vec::new(),
        damaged: 0,
        cut_short: false,
    };
    let mut at = data_begin;
    let mut last_tick: Option<u16> = None;
    let mut now = 0.0f64;
    while at < bytes.len() {
        let kind = bytes[at];
        let body = match kind {
            0 => record_length + 1,
            1 => MARKER_TEXT,
            _ => {
                // Not a block this format has: what follows cannot be trusted.
                log.cut_short = true;
                break;
            }
        };
        let Some(block) = bytes.get(at..at + 4 + body) else {
            log.cut_short = true;
            break;
        };
        at += 4 + body;
        // The clock is 16 bits of 10 microseconds, so it turns over every
        // 0.655 s; records come much closer together than that.
        let tick = u16::from_be_bytes([block[2], block[3]]);
        if let Some(last) = last_tick {
            now += f64::from(tick.wrapping_sub(last)) * TICK;
        }
        last_tick = Some(tick);
        if kind == 1 {
            log.markers.push((now, text(&block[4..])));
            continue;
        }
        let record = &block[4..4 + record_length];
        let sum = record.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte));
        if sum != block[4 + record_length] {
            log.damaged += 1;
            continue;
        }
        log.seconds.push(now);
        let mut offset = 0;
        for (layout, field) in layouts.iter().zip(&mut log.fields) {
            let size = layout.kind.size();
            let raw = layout.kind.read(&record[offset..offset + size]);
            field
                .values
                .push(((raw + layout.transform) * layout.scale) as f32);
            offset += size;
        }
    }
    if log.seconds.is_empty() {
        return Err("This log holds no readings.".into());
    }
    // The record clock turns over too soon to span a pause in logging. A
    // log that carries its own running time is laid out by that instead.
    let own = log.fields.iter().find(|field| {
        field.name.eq_ignore_ascii_case("time")
            && matches!(field.unit.to_lowercase().as_str(), "" | "s" | "sec")
            && field.values.windows(2).all(|pair| pair[1] >= pair[0])
            && field.values.last() > field.values.first()
    });
    if let Some(own) = own {
        let first = f64::from(own.values[0]);
        let by_clock = std::mem::take(&mut log.seconds);
        let by_own: Vec<f64> = own
            .values
            .iter()
            .map(|value| f64::from(*value) - first)
            .collect();
        // Each marker keeps its place between the records around it.
        for marker in &mut log.markers {
            let after = by_clock.partition_point(|seconds| *seconds <= marker.0);
            marker.0 = by_own[after.saturating_sub(1)];
        }
        log.seconds = by_own;
    }
    Ok(log)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up log: two channels, the given records, in either version.
    fn made_up(version: u16, records: &[(u16, u8, i16)], marker_after: Option<usize>) -> Vec<u8> {
        let each = if version == 1 { 55 } else { 89 };
        let first = if version == 1 { 22 } else { 24 };
        let data_begin = (first + 2 * each) as u32;
        let mut bytes = MAGIC.to_vec();
        bytes.extend(version.to_be_bytes());
        bytes.extend([0; 4]);
        if version == 1 {
            bytes.extend(0u16.to_be_bytes());
        } else {
            bytes.extend(0u32.to_be_bytes());
        }
        bytes.extend(data_begin.to_be_bytes());
        bytes.extend(3u16.to_be_bytes());
        bytes.extend(2u16.to_be_bytes());
        let mut field = |code: u8, name: &str, unit: &str, scale: f32, transform: f32| {
            let mut definition = vec![0u8; each];
            definition[0] = code;
            definition[1..1 + name.len()].copy_from_slice(name.as_bytes());
            definition[35..35 + unit.len()].copy_from_slice(unit.as_bytes());
            definition[46..50].copy_from_slice(&scale.to_be_bytes());
            definition[50..54].copy_from_slice(&transform.to_be_bytes());
            bytes.extend(definition);
        };
        field(0, "Gear", "", 1.0, 0.0);
        field(3, "CLT", "C", 0.1, -400.0);
        for (index, (tick, gear, coolant)) in records.iter().enumerate() {
            let mut record = vec![*gear];
            record.extend(coolant.to_be_bytes());
            let sum = record.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte));
            bytes.extend([0, index as u8]);
            bytes.extend(tick.to_be_bytes());
            bytes.extend(record);
            bytes.push(sum);
            if marker_after == Some(index) {
                bytes.extend([1, 0]);
                bytes.extend(tick.to_be_bytes());
                let mut note = [0u8; MARKER_TEXT];
                note[..5].copy_from_slice(b"knock");
                bytes.extend(note);
            }
        }
        bytes
    }

    #[test]
    fn a_log_is_read_in_either_version_with_its_clock_turning_over() {
        // 0.1 s apart; the 16-bit clock turns over between the 2nd and 3rd.
        let records = [(50_000, 3, 1250), (60_000, 3, 1260), (4_464, 4, 1270)];
        for version in [1, 2] {
            let log = read(&made_up(version, &records, Some(1))).unwrap();
            assert_eq!(log.fields.len(), 2);
            assert_eq!(
                (log.fields[1].name.as_str(), log.fields[1].unit.as_str()),
                ("CLT", "C")
            );
            assert_eq!(log.fields[0].values, [3.0, 3.0, 4.0]);
            // (stored - 400) x 0.1
            for (read, wanted) in log.fields[1].values.iter().zip([85.0, 86.0, 87.0]) {
                assert!((read - wanted).abs() < 1e-4, "{read}");
            }
            for (read, wanted) in log.seconds.iter().zip([0.0, 0.1, 0.2]) {
                assert!((read - wanted).abs() < 1e-9, "{read}");
            }
            assert_eq!(log.markers.len(), 1);
            assert_eq!(log.markers[0].1, "knock");
            assert!((log.markers[0].0 - 0.1).abs() < 1e-9);
            assert!(!log.cut_short && log.damaged == 0);
        }
    }

    #[test]
    fn a_log_with_its_own_running_time_is_laid_out_by_it() {
        // Built by hand: a Time channel that jumps 100 s over a pause the
        // 16-bit record clock cannot see.
        let mut bytes = MAGIC.to_vec();
        bytes.extend(1u16.to_be_bytes());
        bytes.extend([0; 4]);
        bytes.extend(0u16.to_be_bytes());
        bytes.extend((22u32 + 55).to_be_bytes());
        bytes.extend(4u16.to_be_bytes());
        bytes.extend(1u16.to_be_bytes());
        let mut definition = vec![0u8; 55];
        definition[0] = 7;
        definition[1..5].copy_from_slice(b"Time");
        definition[35] = b's';
        definition[46..50].copy_from_slice(&1.0f32.to_be_bytes());
        bytes.extend(definition);
        for (tick, time) in [(0u16, 5.0f32), (1000, 5.01), (2000, 105.0)] {
            let record = time.to_be_bytes();
            let sum = record.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte));
            bytes.extend([0, 0]);
            bytes.extend(tick.to_be_bytes());
            bytes.extend(record);
            bytes.push(sum);
        }
        let log = read(&bytes).unwrap();
        for (read, wanted) in log.seconds.iter().zip([0.0, 0.01, 100.0]) {
            assert!((read - wanted).abs() < 1e-4, "{read}");
        }
    }

    #[test]
    fn a_damaged_record_is_left_out_and_a_cut_file_says_so() {
        let records = [(0, 1, 1000), (1000, 2, 1000), (2000, 3, 1000)];
        let mut bytes = made_up(2, &records, None);
        let begin = 24 + 2 * 89;
        // Spoil the second record's coolant, and lose the last byte.
        bytes[begin + 8 + 5] ^= 0xFF;
        bytes.pop();
        let log = read(&bytes).unwrap();
        assert_eq!(log.fields[0].values, [1.0]);
        assert_eq!(log.damaged, 1);
        assert!(log.cut_short);
        assert!(read(b"not a log").is_err());
    }
}
