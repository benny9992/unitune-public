//! The GPS: a u-blox module on the dash's serial port. Like the stock
//! dash, the app finds the port's speed, turns off the sentences it does
//! not need, asks for 10 updates a second and moves the port to 115200
//! baud, then reads the standard RMC, GGA and VTG sentences. It also asks
//! the module for its model and firmware (u-blox's version message).
//! Written from u-blox's published protocol; nothing is copied from the
//! stock dash.

use crate::clock::Utc;

/// One update from the GPS, recorded as the GPS channels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reading {
    pub speed_kmh: f64,
    pub latitude: f64,
    pub longitude: f64,
    pub heading: f64,
    pub altitude: f64,
    pub satellites: f64,
    /// 0 no fix, 1 fix, 2 differential fix.
    pub fix: u8,
    pub utc: Option<Utc>,
}

impl Reading {
    pub fn values(&self) -> [f32; 7] {
        [
            self.speed_kmh as f32,
            self.latitude as f32,
            self.longitude as f32,
            self.heading as f32,
            self.altitude as f32,
            self.satellites as f32,
            f32::from(self.fix),
        ]
    }
}

/// What came off the serial port.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Nmea(String),
    Ubx { class: u8, id: u8, payload: Vec<u8> },
}

/// Splits the serial stream into NMEA sentences (checksum checked) and
/// UBX messages (checksum checked). Anything else is skipped.
#[derive(Default)]
pub struct Splitter {
    buffer: Vec<u8>,
}

impl Splitter {
    pub fn feed(&mut self, bytes: &[u8], out: &mut Vec<Item>) {
        self.buffer.extend_from_slice(bytes);
        let mut at = 0;
        loop {
            let Some(start) = self.buffer[at..]
                .iter()
                .position(|&b| b == b'$' || b == 0xb5)
                .map(|p| p + at)
            else {
                at = self.buffer.len();
                break;
            };
            at = start;
            if self.buffer[at] == b'$' {
                let Some(end) = self.buffer[at..].iter().position(|&b| b == b'\n') else {
                    if self.buffer.len() - at > 120 {
                        at += 1;
                        continue;
                    }
                    break;
                };
                let line = &self.buffer[at..at + end];
                if let Some(sentence) = checked_nmea(line) {
                    out.push(Item::Nmea(sentence));
                    at += end + 1;
                } else {
                    at += 1;
                }
            } else {
                let rest = &self.buffer[at..];
                if rest.len() < 2 {
                    break;
                }
                if rest[1] != 0x62 {
                    at += 1;
                    continue;
                }
                if rest.len() < 6 {
                    break;
                }
                let len = usize::from(u16::from_le_bytes([rest[4], rest[5]]));
                if len > 1024 {
                    at += 1;
                    continue;
                }
                if rest.len() < 8 + len {
                    break;
                }
                let (a, b) = fletcher(&rest[2..6 + len]);
                if rest[6 + len] == a && rest[7 + len] == b {
                    out.push(Item::Ubx {
                        class: rest[2],
                        id: rest[3],
                        payload: rest[6..6 + len].to_vec(),
                    });
                    at += 8 + len;
                } else {
                    at += 1;
                }
            }
        }
        self.buffer.drain(..at);
        if self.buffer.len() > 4096 {
            self.buffer.clear();
        }
    }
}

fn checked_nmea(line: &[u8]) -> Option<String> {
    let line = std::str::from_utf8(line).ok()?.trim_end();
    let body = line.strip_prefix('$')?;
    let (body, sum) = body.rsplit_once('*')?;
    let sum = u8::from_str_radix(sum.get(..2)?, 16).ok()?;
    (body.bytes().fold(0, |acc, b| acc ^ b) == sum).then(|| body.to_owned())
}

/// UBX checksum over class, id, length and payload.
fn fletcher(bytes: &[u8]) -> (u8, u8) {
    bytes.iter().fold((0u8, 0u8), |(a, b), &byte| {
        let a = a.wrapping_add(byte);
        (a, b.wrapping_add(a))
    })
}

pub fn ubx(class: u8, id: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![0xb5, 0x62, class, id];
    out.extend((payload.len() as u16).to_le_bytes());
    out.extend_from_slice(payload);
    let (a, b) = fletcher(&out[2..]);
    out.extend([a, b]);
    out
}

/// Stop one NMEA sentence on every port (CFG-MSG, class 0xF0).
pub fn sentence_off(nmea_id: u8) -> Vec<u8> {
    ubx(0x06, 0x01, &[0xf0, nmea_id, 0, 0, 0, 0, 0, 0])
}

/// Updates every `ms` milliseconds (CFG-RATE), on GPS time.
pub fn rate(ms: u16) -> Vec<u8> {
    let mut payload = ms.to_le_bytes().to_vec();
    payload.extend([1, 0, 1, 0]);
    ubx(0x06, 0x08, &payload)
}

/// The first serial port at this speed, 8N1, UBX and NMEA in and out
/// (CFG-PRT).
pub fn port_speed(baud: u32) -> Vec<u8> {
    let mut payload = vec![1, 0, 0, 0];
    payload.extend(0x0000_08d0u32.to_le_bytes());
    payload.extend(baud.to_le_bytes());
    payload.extend(0x0003u16.to_le_bytes());
    payload.extend(0x0003u16.to_le_bytes());
    payload.extend([0, 0, 0, 0]);
    ubx(0x06, 0x00, &payload)
}

/// Ask for the model and firmware (MON-VER).
pub fn version_poll() -> Vec<u8> {
    ubx(0x0a, 0x04, &[])
}

/// GLL, GSA and GSV are not used; RMC, VTG and GGA are.
pub const UNUSED_SENTENCES: [u8; 3] = [0x01, 0x02, 0x03];

/// The module's own words from a MON-VER reply: software, hardware and
/// any extension lines such as `MOD=NEO-M8N`.
pub fn version_text(payload: &[u8]) -> Option<String> {
    let text = |bytes: &[u8]| {
        String::from_utf8_lossy(bytes)
            .trim_end_matches('\0')
            .trim()
            .to_owned()
    };
    if payload.len() < 40 {
        return None;
    }
    let mut parts = vec![
        text(&payload[..30]),
        format!("hardware {}", text(&payload[30..40])),
    ];
    parts.extend(
        payload[40..]
            .chunks(30)
            .map(text)
            .filter(|part| !part.is_empty()),
    );
    Some(parts.join(", "))
}

/// Keeps the latest of each sentence and gives a reading once per update.
#[derive(Debug, Default)]
pub struct Fixer {
    speed_kmh: Option<f64>,
    heading: Option<f64>,
    date: Option<(i32, u32, u32)>,
    rmc_valid: bool,
    gga_seen: bool,
}

impl Fixer {
    /// Take one sentence. A reading comes on each GGA, which u-blox sends
    /// last of the three in an update, or on RMC if no GGA ever comes.
    pub fn take(&mut self, sentence: &str) -> Option<Reading> {
        let fields: Vec<&str> = sentence.split(',').collect();
        let kind = fields.first()?.get(2..)?;
        let number = |index: usize| fields.get(index).and_then(|f| f.parse::<f64>().ok());
        match kind {
            "RMC" => {
                self.rmc_valid = fields.get(2) == Some(&"A");
                self.speed_kmh = number(7).map(|knots| knots * 1.852);
                self.heading = number(8);
                self.date = fields.get(9).and_then(|d| parse_date(d));
                if self.gga_seen {
                    return None;
                }
                Some(Reading {
                    speed_kmh: self.shown_speed(),
                    latitude: angle(fields.get(3)?, fields.get(4)?),
                    longitude: angle(fields.get(5)?, fields.get(6)?),
                    heading: self.heading.unwrap_or(f64::NAN),
                    altitude: f64::NAN,
                    satellites: f64::NAN,
                    fix: u8::from(self.rmc_valid),
                    utc: self.utc(fields.get(1)?),
                })
            }
            "VTG" => {
                if let Some(speed) = number(7) {
                    self.speed_kmh = Some(speed);
                }
                if let Some(heading) = number(1) {
                    self.heading = Some(heading);
                }
                None
            }
            "GGA" => {
                self.gga_seen = true;
                let fix = number(6).map_or(0, |q| if q >= 2.0 { 2 } else { q as u8 });
                Some(Reading {
                    speed_kmh: if fix > 0 {
                        self.shown_speed()
                    } else {
                        f64::NAN
                    },
                    latitude: angle(fields.get(2)?, fields.get(3)?),
                    longitude: angle(fields.get(4)?, fields.get(5)?),
                    heading: self.heading.unwrap_or(f64::NAN),
                    altitude: number(9).unwrap_or(f64::NAN),
                    satellites: number(7).unwrap_or(f64::NAN),
                    fix,
                    utc: self.utc(fields.get(1)?),
                })
            }
            _ => None,
        }
    }

    fn shown_speed(&self) -> f64 {
        if self.rmc_valid || self.gga_seen {
            self.speed_kmh.unwrap_or(f64::NAN)
        } else {
            f64::NAN
        }
    }

    fn utc(&self, time: &str) -> Option<Utc> {
        let (year, month, day) = self.date?;
        let hour = time.get(0..2)?.parse().ok()?;
        let minute = time.get(2..4)?.parse().ok()?;
        let second = time.get(4..6)?.parse().ok()?;
        Some(Utc {
            year,
            month,
            day,
            hour,
            minute,
            second,
        })
    }
}

fn parse_date(date: &str) -> Option<(i32, u32, u32)> {
    if date.len() != 6 {
        return None;
    }
    let day = date[0..2].parse().ok()?;
    let month = date[2..4].parse().ok()?;
    let year: i32 = date[4..6].parse().ok()?;
    ((1..=12).contains(&month) && (1..=31).contains(&day)).then_some((2000 + year, month, day))
}

/// `ddmm.mmmm` (or `dddmm.mmmm`) and a hemisphere to signed degrees.
fn angle(value: &str, side: &str) -> f64 {
    let Ok(raw) = value.parse::<f64>() else {
        return f64::NAN;
    };
    let degrees = (raw / 100.0).trunc();
    let decimal = degrees + (raw - degrees * 100.0) / 60.0;
    if matches!(side, "S" | "W") {
        -decimal
    } else {
        decimal
    }
}

/// Status of the GPS for the settings screen.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    pub port: String,
    pub baud: Option<u32>,
    pub model: Option<String>,
    /// Whether the module accepted 10 updates a second.
    pub ten_hz: Option<bool>,
    pub note: String,
}

#[cfg(target_os = "linux")]
pub use reader::run;

/// The name `--gps` takes for the pretend GPS.
pub const PRETEND: &str = "pretend";

/// A pretend GPS for testing without one (on the PC, say): a made-up drive
/// that repeats every minute (stopped, away to 120 km/h, cruise, brake,
/// stopped), 10 readings a second, timed by the computer's clock.
pub fn pretend(clock: crate::clock::Clock, events: std::sync::mpsc::Sender<crate::live::Event>) {
    use crate::live::Event;
    let status = Status {
        port: PRETEND.into(),
        baud: None,
        model: Some("pretend GPS".into()),
        ten_hz: Some(true),
        note: "A made-up drive for testing; no GPS is read.".into(),
    };
    if events.send(Event::Gps(status)).is_err() {
        return;
    }
    let (mut latitude, mut longitude) = (-33.8035_f64, 150.8708_f64);
    let heading = 45.0_f64;
    let mut last = clock.micros();
    loop {
        std::thread::sleep(std::time::Duration::from_millis(100));
        let now = clock.micros();
        let step = (now - last) as f64 / 1e6;
        last = now;
        let speed_kmh = pretend_speed((now as f64 / 1e6) % 60.0);
        let metres = speed_kmh / 3.6 * step;
        latitude += metres * heading.to_radians().cos() / 111_320.0;
        longitude +=
            metres * heading.to_radians().sin() / (111_320.0 * latitude.to_radians().cos());
        let epoch = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs() as i64);
        let reading = Reading {
            speed_kmh,
            latitude,
            longitude,
            heading,
            altitude: 50.0,
            satellites: 11.0,
            fix: 1,
            utc: Some(crate::clock::Utc::from_epoch(epoch)),
        };
        if events.send(Event::Fix(now, reading)).is_err() {
            return;
        }
    }
}

/// The pretend drive's speed in km/h, `second` into its minute.
fn pretend_speed(second: f64) -> f64 {
    match second {
        s if s < 10.0 => 0.0,
        s if s < 25.0 => 120.0 * (s - 10.0) / 15.0,
        s if s < 40.0 => 120.0,
        s if s < 52.0 => 120.0 * (52.0 - s) / 12.0,
        _ => 0.0,
    }
}

#[cfg(target_os = "linux")]
mod reader {
    use super::*;
    use crate::clock::Clock;
    use crate::live::Event;
    use crate::serial::Serial;
    use std::sync::mpsc::Sender;
    use std::time::{Duration, Instant};

    const SPEEDS: [u32; 4] = [115_200, 9600, 38_400, 4800];

    /// Find the module, set it up and pass on its readings until the app
    /// closes. Tries again every few seconds while nothing answers.
    pub fn run(port: String, clock: Clock, events: Sender<Event>) {
        loop {
            let mut status = Status {
                port: port.clone(),
                ..Status::default()
            };
            match find(&port) {
                Ok((serial, baud)) => {
                    status.baud = Some(baud);
                    if events.send(Event::Gps(status.clone())).is_err() {
                        return;
                    }
                    if !read(serial, baud, status, &clock, &events) {
                        return;
                    }
                }
                Err(error) => {
                    status.note = error;
                    if events.send(Event::Gps(status)).is_err() {
                        return;
                    }
                }
            }
            std::thread::sleep(Duration::from_secs(3));
        }
    }

    fn find(port: &str) -> Result<(Serial, u32), String> {
        let mut serial = Serial::open(port, SPEEDS[0])
            .map_err(|error| format!("{port} could not be opened: {error}"))?;
        for baud in SPEEDS {
            serial
                .set_speed(baud)
                .map_err(|error| format!("{port} could not be set to {baud}: {error}"))?;
            if hears_nmea(&mut serial, Duration::from_millis(1500)) {
                return Ok((serial, baud));
            }
        }
        Err(format!("Nothing readable on {port} at any usual speed."))
    }

    fn hears_nmea(serial: &mut Serial, wait: Duration) -> bool {
        let started = Instant::now();
        let mut splitter = Splitter::default();
        let (mut items, mut buffer, mut good) = (Vec::new(), [0u8; 512], 0);
        while started.elapsed() < wait {
            let count = serial.read(&mut buffer).unwrap_or(0);
            splitter.feed(&buffer[..count], &mut items);
            good += items
                .drain(..)
                .filter(|item| matches!(item, Item::Nmea(_)))
                .count();
            if good >= 2 {
                return true;
            }
        }
        false
    }

    /// Set the module up, then read. Returns false when the app is closing.
    fn read(
        mut serial: Serial,
        baud: u32,
        mut status: Status,
        clock: &Clock,
        events: &Sender<Event>,
    ) -> bool {
        let mut setup: Vec<u8> = UNUSED_SENTENCES
            .iter()
            .flat_map(|&id| sentence_off(id))
            .collect();
        setup.extend(rate(100));
        let _ = serial.write_all(&setup);
        if baud != 115_200 {
            let _ = serial.write_all(&port_speed(115_200));
            let _ = serial.drain();
            std::thread::sleep(Duration::from_millis(150));
            if serial.set_speed(115_200).is_ok() && hears_nmea(&mut serial, Duration::from_secs(2))
            {
                status.baud = Some(115_200);
            } else {
                // Still at the old speed: carry on there.
                let _ = serial.set_speed(baud);
            }
        }
        let _ = serial.write_all(&version_poll());
        let mut splitter = Splitter::default();
        let mut fixer = Fixer::default();
        let (mut items, mut buffer) = (Vec::new(), [0u8; 1024]);
        let mut last = Instant::now();
        let mut asked = Instant::now();
        let _ = events.send(Event::Gps(status.clone()));
        loop {
            let count = match serial.read(&mut buffer) {
                Ok(count) => count,
                Err(error) => {
                    status.note = format!("Reading the GPS stopped: {error}");
                    return events.send(Event::Gps(status)).is_ok();
                }
            };
            if count > 0 {
                last = Instant::now();
            } else if last.elapsed() > Duration::from_secs(5) {
                status.note = "The GPS went quiet.".into();
                return events.send(Event::Gps(status)).is_ok();
            }
            if status.model.is_none() && asked.elapsed() > Duration::from_secs(3) {
                let _ = serial.write_all(&version_poll());
                asked = Instant::now();
            }
            splitter.feed(&buffer[..count], &mut items);
            for item in items.drain(..) {
                match item {
                    Item::Nmea(sentence) => {
                        if let Some(reading) = fixer.take(&sentence)
                            && events.send(Event::Fix(clock.micros(), reading)).is_err()
                        {
                            return false;
                        }
                    }
                    Item::Ubx { class, id, payload } => {
                        let changed = match (class, id) {
                            (0x0a, 0x04) => {
                                status.model = version_text(&payload);
                                true
                            }
                            (0x05, ack) if payload.get(..2) == Some(&[0x06, 0x08]) => {
                                status.ten_hz = Some(ack == 0x01);
                                true
                            }
                            _ => false,
                        };
                        if changed && events.send(Event::Gps(status.clone())).is_err() {
                            return false;
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sentence(body: &str) -> String {
        let sum = body.bytes().fold(0, |acc, b| acc ^ b);
        format!("${body}*{sum:02X}\r\n")
    }

    #[test]
    fn splitter_finds_sentences_and_ubx_between_noise() {
        let mut stream = b"\x00garbage".to_vec();
        stream.extend(
            sentence("GPGGA,123519.00,3351.6000,S,15112.6000,E,1,09,0.9,45.0,M,,M,,").bytes(),
        );
        stream.extend(ubx(0x05, 0x01, &[0x06, 0x08]));
        stream.extend(b"$GPRMC,bad*01\r\n");
        let mut splitter = Splitter::default();
        let mut items = Vec::new();
        // Byte by byte, as a serial port may hand it over.
        for byte in &stream {
            splitter.feed(std::slice::from_ref(byte), &mut items);
        }
        assert_eq!(items.len(), 2, "{items:?}");
        assert!(matches!(&items[0], Item::Nmea(s) if s.starts_with("GPGGA")));
        assert_eq!(
            items[1],
            Item::Ubx {
                class: 5,
                id: 1,
                payload: vec![6, 8]
            }
        );
    }

    #[test]
    fn one_update_gives_one_reading() {
        let mut fixer = Fixer::default();
        let rmc = "GNRMC,033015.00,A,3351.6000,S,15112.6000,E,54.0,270.5,121226,,,A";
        let vtg = "GNVTG,270.5,T,,M,54.0,N,100.0,K,A";
        let gga = "GNGGA,033015.00,3351.6000,S,15112.6000,E,1,09,0.9,45.0,M,22.0,M,,";
        // Before any GGA, RMC gives the reading.
        let first = fixer.take(rmc).unwrap();
        assert!((first.speed_kmh - 54.0 * 1.852).abs() < 1e-9);
        assert_eq!(first.fix, 1);
        assert_eq!(fixer.take(vtg), None);
        let reading = fixer.take(gga).unwrap();
        assert_eq!(reading.speed_kmh, 100.0);
        assert!((reading.latitude + 33.86).abs() < 1e-9);
        assert!((reading.longitude - 151.21).abs() < 1e-9);
        assert_eq!(
            (reading.satellites, reading.altitude, reading.fix),
            (9.0, 45.0, 1)
        );
        assert_eq!(reading.utc.unwrap().epoch(), 1_797_046_215);
        // Once GGA has come, RMC no longer gives a second reading.
        assert_eq!(fixer.take(rmc), None);
        let lost = fixer.take("GNGGA,033016.00,,,,,0,00,99.9,,,,,,").unwrap();
        assert_eq!(lost.fix, 0);
        assert!(lost.speed_kmh.is_nan() && lost.latitude.is_nan());
    }

    #[test]
    fn setup_messages_have_u_blox_checksums() {
        // CFG-RATE 100 ms, as u-center writes it.
        assert_eq!(
            rate(100),
            [
                0xb5, 0x62, 0x06, 0x08, 0x06, 0x00, 0x64, 0x00, 0x01, 0x00, 0x01, 0x00, 0x7a, 0x12
            ]
        );
        // MON-VER poll.
        assert_eq!(
            version_poll(),
            [0xb5, 0x62, 0x0a, 0x04, 0x00, 0x00, 0x0e, 0x34]
        );
        assert_eq!(port_speed(115_200).len(), 28);
        let mut payload = b"ROM CORE 3.01 (107888)\0\0\0\0\0\0\0\0".to_vec();
        payload.extend(b"00080000\0\0");
        payload.extend(b"MOD=NEO-M8N\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0");
        assert_eq!(
            version_text(&payload).unwrap(),
            "ROM CORE 3.01 (107888), hardware 00080000, MOD=NEO-M8N"
        );
    }
}
