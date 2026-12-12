//! One clock for everything recorded in a power cycle, and the wall-clock
//! date for naming files and showing the time.

use std::time::Instant;

/// Microseconds since the app started. CAN frames, GPS readings and the
/// candump lines all take their time from one of these, so the `.unilog`
/// and the candump line up exactly.
#[derive(Debug, Clone, Copy)]
pub struct Clock {
    start: Instant,
}

impl Clock {
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
        }
    }

    pub fn micros(&self) -> u64 {
        self.start.elapsed().as_micros() as u64
    }
}

impl Default for Clock {
    fn default() -> Self {
        Self::new()
    }
}

/// Seconds as recorded in the `.unilog` for a time in microseconds.
pub fn seconds(micros: u64) -> f64 {
    micros as f64 / 1e6
}

/// A moment in UTC, as the GPS gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Utc {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

/// A wall-clock time for showing: either local time, or UTC where the
/// local time zone is not known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wall {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub utc: bool,
}

impl Utc {
    /// Seconds since 1970, from the civil date (Howard Hinnant's method).
    pub fn epoch(&self) -> i64 {
        let (year, month) = if self.month <= 2 {
            (self.year as i64 - 1, self.month as i64 + 9)
        } else {
            (self.year as i64, self.month as i64 - 3)
        };
        let era = year.div_euclid(400);
        let year_of_era = year - era * 400;
        let day_of_year = (153 * month + 2) / 5 + self.day as i64 - 1;
        let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
        let days = era * 146_097 + day_of_era - 719_468;
        days * 86_400 + self.hour as i64 * 3600 + self.minute as i64 * 60 + self.second as i64
    }

    /// The civil date and time of seconds since 1970 (Hinnant's method).
    pub fn from_epoch(epoch: i64) -> Self {
        let days = epoch.div_euclid(86_400);
        let of_day = epoch.rem_euclid(86_400);
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let day_of_era = z - era * 146_097;
        let year_of_era =
            (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let mp = (5 * day_of_year + 2) / 153;
        let day = (day_of_year - (153 * mp + 2) / 5 + 1) as u32;
        let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
        let year = (year_of_era + era * 400 + i64::from(month <= 2)) as i32;
        Self {
            year,
            month,
            day,
            hour: (of_day / 3600) as u32,
            minute: (of_day / 60 % 60) as u32,
            second: (of_day % 60) as u32,
        }
    }

    /// This moment in the system's local time zone (set on the card with
    /// `timedatectl set-timezone`), or as UTC where that cannot be read.
    pub fn wall(&self) -> Wall {
        local(self.epoch()).unwrap_or(Wall {
            year: self.year,
            month: self.month,
            day: self.day,
            hour: self.hour,
            minute: self.minute,
            second: self.second,
            utc: true,
        })
    }
}

#[cfg(target_os = "linux")]
fn local(epoch: i64) -> Option<Wall> {
    // time_t is 32-bit on a 32-bit Pi OS, so the conversion can fail there.
    #[allow(clippy::useless_conversion)]
    let time: libc::time_t = epoch.try_into().ok()?;
    // SAFETY: localtime_r only writes the struct it is given.
    let mut out: libc::tm = unsafe { std::mem::zeroed() };
    let done = unsafe { libc::localtime_r(&time, &mut out) };
    if done.is_null() {
        return None;
    }
    Some(Wall {
        year: out.tm_year + 1900,
        month: (out.tm_mon + 1) as u32,
        day: out.tm_mday as u32,
        hour: out.tm_hour as u32,
        minute: out.tm_min as u32,
        second: out.tm_sec as u32,
        utc: false,
    })
}

#[cfg(not(target_os = "linux"))]
fn local(_epoch: i64) -> Option<Wall> {
    None
}

impl Wall {
    /// For a file name: `2026-12-12 1430`.
    pub fn file_part(&self) -> String {
        format!(
            "{:04}-{:02}-{:02} {:02}{:02}",
            self.year, self.month, self.day, self.hour, self.minute
        )
    }

    pub fn clock(&self) -> String {
        format!(
            "{:02}:{:02}{}",
            self.hour,
            self.minute,
            if self.utc { " UTC" } else { "" }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_epoch_undoes_epoch() {
        for epoch in [0, 951_782_400, 1_709_251_199, 1_797_046_215, 4_107_542_399] {
            assert_eq!(Utc::from_epoch(epoch).epoch(), epoch);
        }
        let leap = Utc::from_epoch(1_709_251_199);
        assert_eq!((leap.year, leap.month, leap.day), (2024, 2, 29));
    }

    #[test]
    fn epoch_matches_known_dates() {
        let start = Utc {
            year: 1970,
            month: 1,
            day: 1,
            hour: 0,
            minute: 0,
            second: 0,
        };
        assert_eq!(start.epoch(), 0);
        let day = Utc {
            year: 2026,
            month: 12,
            day: 12,
            hour: 3,
            minute: 30,
            second: 15,
        };
        // date -u -d '2026-12-12 03:30:15' +%s
        assert_eq!(day.epoch(), 1_797_046_215);
        let leap = Utc {
            year: 2024,
            month: 2,
            day: 29,
            hour: 23,
            minute: 59,
            second: 59,
        };
        assert_eq!(leap.epoch(), 1_709_251_199);
    }
}
