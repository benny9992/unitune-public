//! Logs exported from Haltech NSP as text. The file opens with
//! `%DataLog%`, lists each channel with its kind, and then has one row per
//! moment: the time of day and each channel's whole-number reading.
//!
//! How each kind's whole number becomes a reading was worked out from two
//! public NSP exports and checked against what they must be (coolant in
//! kelvin tenths, lambda in thousandths). No kind is guessed: one that is
//! not in the list is shown as stored and says so in its unit.

use crate::mlg::Field;

pub struct HaltechCsv {
    pub seconds: Vec<f64>,
    pub fields: Vec<Field>,
    /// How many channels are shown as stored, their kind not being known.
    pub as_stored: usize,
}

pub fn is_haltech_csv(bytes: &[u8]) -> bool {
    bytes
        .strip_prefix(b"\xEF\xBB\xBF")
        .unwrap_or(bytes)
        .starts_with(b"%DataLog%")
}

/// NSP writes this for a channel that has no reading.
const NO_READING: f64 = -2_147_480_000.0;

/// A kind's unit, what the stored number is multiplied by, and what is
/// then added.
fn shown(kind: &str) -> Option<(&'static str, f64, f64)> {
    Some(match kind {
        "EngineSpeed" => ("rpm", 1.0, 0.0),
        // Stored as absolute tenths of a kPa.
        "AbsPressure" => ("kPa", 0.1, 0.0),
        // Stored the same way and shown by NSP as gauge.
        "Pressure" => ("kPa gauge", 0.1, -101.3),
        "Percentage" => ("%", 0.1, 0.0),
        "Angle" => ("deg", 0.1, 0.0),
        // Tenths of a kelvin.
        "Temperature" => ("C", 0.1, -273.15),
        "BatteryVoltage" => ("V", 0.001, 0.0),
        "Speed" => ("km/h", 0.1, 0.0),
        // Thousandths of lambda, whatever the name says.
        "AFR" => ("LA", 0.001, 0.0),
        "Time_us" => ("ms", 0.001, 0.0),
        "Time_ms" => ("ms", 1.0, 0.0),
        "Decibel" => ("dB", 0.01, 0.0),
        "Raw" | "Gear" => ("", 1.0, 0.0),
        _ => return None,
    })
}

/// `HH:MM:SS.mmm` as seconds into the day.
fn time_of_day(text: &str) -> Option<f64> {
    let mut parts = text.trim().split(':');
    let hours: f64 = parts.next()?.parse().ok()?;
    let minutes: f64 = parts.next()?.parse().ok()?;
    let seconds: f64 = parts.next()?.parse().ok()?;
    parts
        .next()
        .is_none()
        .then_some(hours * 3600.0 + minutes * 60.0 + seconds)
}

pub fn read(bytes: &[u8]) -> Result<HaltechCsv, String> {
    if !is_haltech_csv(bytes) {
        return Err(
            "This is not a log exported from Haltech NSP: it does not begin with %DataLog%.".into(),
        );
    }
    let text = String::from_utf8_lossy(bytes);
    let mut fields: Vec<Field> = Vec::new();
    let mut scales: Vec<(f64, f64)> = Vec::new();
    let mut as_stored = 0;
    let mut seconds = Vec::new();
    let mut first_time: Option<f64> = None;
    let mut days = 0.0;
    let mut last_time = 0.0;
    for line in text.lines() {
        let line = line.trim_end();
        if let Some((key, value)) = line.split_once(" : ").or_else(|| line.split_once(":")) {
            let (key, value) = (key.trim(), value.trim());
            match key {
                "Channel" => {
                    fields.push(Field {
                        name: value.to_owned(),
                        unit: String::new(),
                        values: Vec::new(),
                    });
                    scales.push((1.0, 0.0));
                    continue;
                }
                "Type" if seconds.is_empty() => {
                    if let (Some(field), Some(scale)) = (fields.last_mut(), scales.last_mut()) {
                        match shown(value) {
                            Some((unit, by, add)) => {
                                field.unit = unit.to_owned();
                                *scale = (by, add);
                            }
                            None => {
                                field.unit = format!("{value}, as stored");
                                as_stored += 1;
                            }
                        }
                    }
                    continue;
                }
                _ => {}
            }
        }
        // A row of readings starts with the time of day.
        let mut cells = line.split(',');
        let Some(time) = cells.next().and_then(time_of_day) else {
            continue;
        };
        if fields.is_empty() {
            continue;
        }
        // Past midnight the time of day starts again.
        if first_time.is_some() && time + 1.0 < last_time {
            days += 86_400.0;
        }
        last_time = time;
        let first = *first_time.get_or_insert(time);
        seconds.push(time + days - first);
        for (field, (by, add)) in fields.iter_mut().zip(&scales) {
            let reading = cells
                .next()
                .and_then(|cell| cell.trim().parse::<f64>().ok())
                .filter(|stored| *stored > NO_READING)
                .map_or(f32::NAN, |stored| (stored * by + add) as f32);
            field.values.push(reading);
        }
    }
    if seconds.is_empty() {
        return Err("This Haltech log lists its channels but holds no readings.".into());
    }
    Ok(HaltechCsv {
        seconds,
        fields,
        as_stored,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_nsp_export_is_read_with_each_kind_in_its_own_unit() {
        let text = "%DataLog%\r\nDataLogVersion : 1.1\r\nSoftware : Haltech NSP\r\n\
Channel : RPM\r\nID : 384\r\nType : EngineSpeed\r\nDisplayMaxMin : 20000,0\r\n\
Channel : Coolant Temperature\r\nID : 1\r\nType : Temperature\r\nDisplayMaxMin : 4731,2331\r\n\
Channel : Manifold Pressure\r\nID : 2\r\nType : Pressure\r\nDisplayMaxMin : 4013,13\r\n\
Channel : Wideband O2 1\r\nID : 3\r\nType : AFR\r\nDisplayMaxMin : 1600,400\r\n\
Channel : Undriven Wheel Speed\r\nID : 4\r\nType : Speed\r\nDisplayMaxMin : 4000,0\r\n\
Channel : Odometer\r\nID : 5\r\nType : DrivenDistance\r\nDisplayMaxMin : 1,0\r\n\
Log Source : 20\r\nLog Number : 7\r\nLog : 20250718 23:59:59\r\n\
23:59:59.980,1225,3570,413,832,-2147483617,12\r\n\
00:00:00.000,1300,3571,1013,1000,515,13\r\n";
        let log = read(text.as_bytes()).unwrap();
        let named = |name: &str| log.fields.iter().find(|field| field.name == name).unwrap();
        assert_eq!(named("RPM").values, [1225.0, 1300.0]);
        assert_eq!(named("RPM").unit, "rpm");
        assert!((named("Coolant Temperature").values[0] - 83.85).abs() < 0.01);
        // 41.3 kPa absolute is 60 below the air outside.
        assert!((named("Manifold Pressure").values[0] + 60.0).abs() < 0.01);
        assert!(named("Manifold Pressure").values[1].abs() < 0.01);
        assert!((named("Wideband O2 1").values[0] - 0.832).abs() < 1e-6);
        assert_eq!(named("Wideband O2 1").unit, "LA");
        // No reading, then 51.5 km/h.
        assert!(named("Undriven Wheel Speed").values[0].is_nan());
        assert!((named("Undriven Wheel Speed").values[1] - 51.5).abs() < 1e-4);
        // A kind that is not known is shown as stored, and says so.
        assert_eq!(named("Odometer").values, [12.0, 13.0]);
        assert_eq!(named("Odometer").unit, "DrivenDistance, as stored");
        assert_eq!(log.as_stored, 1);
        // The clock runs on through midnight.
        assert!((log.seconds[1] - 0.02).abs() < 1e-6, "{:?}", log.seconds);
        assert!(read(b"Format,MoTeC CSV File").is_err());
    }
}
