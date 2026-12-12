//! What "Apply to the ECU as it goes" remembers from one session to the
//! next, for one table of one ECU.
//!
//! It keeps what happened to each cell, never the lambda readings that
//! led to it: once a correction is applied, the readings that asked for
//! it describe a table that is no longer there, and counting them again
//! would push the cell twice for one error. So a session still judges
//! only from readings taken since a cell last changed; this is the
//! record beside that, for the tuner to look at. Nothing here stops or
//! limits anything.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use ecuworkbench_core::ecu::Site;

/// Reversals between sessions at which a cell is marked as swinging: up
/// in one session and down in a later one, twice over. One reversal is
/// as likely the first session overshooting. Chosen in a chat.
pub const SWINGING_AT: u32 = 2;
/// Two values of a cell closer than this are the same value: a table
/// shown to one decimal place read back from the ECU.
const SAME: f64 = 0.051;
/// The newest sessions kept in the file.
const SESSIONS_KEPT: usize = 60;
const HEADER: &str = "unitune auto tune memory 1";

/// One cell's story.
#[derive(Debug, Clone, PartialEq)]
pub struct Cell {
    /// Its value when it was first seen here.
    pub first: f64,
    /// Its value as it was last left.
    pub last: f64,
    /// How many sessions moved it.
    pub sessions: u32,
    /// The last session that moved it, 0 for none.
    pub last_session: u32,
    /// Which way that session left it against where it found it: 1 up,
    /// -1 down, 0 for no move.
    pub last_way: i8,
    /// How many times a session moved it the other way to the session
    /// that moved it before.
    pub swings: u32,
    /// With enough readings since its last change, it asks for less
    /// than is worth a write.
    pub settled: bool,
    /// What its readings last asked for, in percent.
    pub asked: f64,
    /// How many readings that was from.
    pub readings: usize,
}

/// How a cell stands, for the map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// No session has had enough readings in it.
    NeverVisited,
    /// It has been moved, or asks to be, and has not settled since.
    StillMoving,
    /// Enough readings, and nothing worth writing asked for.
    Settled,
    /// Sessions keep moving it back and forth: something other than
    /// this table is moving lambda there.
    Swinging,
}

/// One session, as the log lists it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Session {
    pub number: u32,
    pub when: String,
    /// Cells it moved.
    pub moved: usize,
    /// The most it moved one cell, in percent of where it found it.
    pub most: f64,
    /// Lowest and highest coolant and inlet air temperature while it
    /// was applying, where the ECU gives them.
    pub coolant: Option<(f64, f64)>,
    pub air: Option<(f64, f64)>,
}

/// The session going on now.
#[derive(Debug, Clone, Default)]
struct Current {
    log: Session,
    /// Each cell's value when this session first touched it.
    found: BTreeMap<Site, f64>,
    /// The cells it has changed.
    moved: BTreeSet<Site>,
    /// What was remembered when it began, for a session that is undone.
    before: BTreeMap<Site, Cell>,
}

#[derive(Debug, Clone, Default)]
pub struct Memory {
    pub cells: BTreeMap<Site, Cell>,
    /// Oldest first.
    pub sessions: Vec<Session>,
    file: Option<PathBuf>,
    current: Option<Current>,
}

/// The file a table of an ECU is remembered in: named for the ECU's
/// address, less the adapter it was reached through, and the table.
pub fn file_for(folder: &Path, address: &str, table: &str) -> PathBuf {
    let plain = |text: &str| {
        let kept: String = text
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        kept.trim_matches('-').to_owned()
    };
    let address = address.trim().split('%').next().unwrap_or_default();
    let ecu = match plain(address) {
        ecu if ecu.is_empty() => "no-address".to_owned(),
        ecu => ecu,
    };
    folder.join(format!("{ecu} {}.txt", plain(table)))
}

fn range(text: &str) -> Option<(f64, f64)> {
    let (low, high) = text.split_once("..")?;
    Some((low.parse().ok()?, high.parse().ok()?))
}

fn range_text(range: Option<(f64, f64)>) -> String {
    range.map_or_else(String::new, |(low, high)| format!("{low:.1}..{high:.1}"))
}

fn widen(range: &mut Option<(f64, f64)>, value: Option<f64>) {
    let Some(value) = value.filter(|value| value.is_finite()) else {
        return;
    };
    *range = Some(match *range {
        Some((low, high)) => (low.min(value), high.max(value)),
        None => (value, value),
    });
}

impl Memory {
    /// What is remembered in `file`, or nothing yet. A line that cannot
    /// be read is left out: this is a record, not something to fail on.
    pub fn open(file: PathBuf) -> Self {
        let mut memory = Self {
            file: Some(file.clone()),
            ..Self::default()
        };
        let Ok(text) = std::fs::read_to_string(&file) else {
            return memory;
        };
        for line in text.lines() {
            let parts: Vec<&str> = line.split('|').collect();
            match parts.as_slice() {
                ["session", number, when, moved, most, coolant, air] => {
                    if let (Ok(number), Ok(moved), Ok(most)) =
                        (number.parse(), moved.parse(), most.parse())
                    {
                        memory.sessions.push(Session {
                            number,
                            when: (*when).to_owned(),
                            moved,
                            most,
                            coolant: range(coolant),
                            air: range(air),
                        });
                    }
                }
                [
                    "cell",
                    site,
                    first,
                    last,
                    sessions,
                    last_session,
                    last_way,
                    swings,
                    settled,
                    asked,
                    readings,
                ] => {
                    let site: Vec<u64> = site
                        .split_whitespace()
                        .filter_map(|part| part.parse().ok())
                        .collect();
                    let read = (|| {
                        Some(Cell {
                            first: first.parse().ok()?,
                            last: last.parse().ok()?,
                            sessions: sessions.parse().ok()?,
                            last_session: last_session.parse().ok()?,
                            last_way: last_way.parse().ok()?,
                            swings: swings.parse().ok()?,
                            settled: *settled == "1",
                            asked: asked.parse().ok()?,
                            readings: readings.parse().ok()?,
                        })
                    })();
                    if let (&[x, y, z], Some(cell)) = (site.as_slice(), read) {
                        memory.cells.insert([x, y, z], cell);
                    }
                }
                _ => {}
            }
        }
        memory
    }

    /// Whether there is anything to show.
    pub fn is_empty(&self) -> bool {
        self.cells.is_empty() && self.sessions.is_empty() && self.current.is_none()
    }

    fn text(&self) -> String {
        let mut text = format!("{HEADER}\n");
        let sessions: Vec<&Session> = self
            .sessions
            .iter()
            .chain(self.current.iter().map(|current| &current.log))
            .filter(|session| session.moved > 0)
            .collect();
        for session in sessions
            .iter()
            .skip(sessions.len().saturating_sub(SESSIONS_KEPT))
        {
            text.push_str(&format!(
                "session|{}|{}|{}|{:.2}|{}|{}\n",
                session.number,
                session.when.replace('|', " "),
                session.moved,
                session.most,
                range_text(session.coolant),
                range_text(session.air)
            ));
        }
        for (site, cell) in &self.cells {
            text.push_str(&format!(
                "cell|{} {} {}|{}|{}|{}|{}|{}|{}|{}|{:.2}|{}\n",
                site[0],
                site[1],
                site[2],
                cell.first,
                cell.last,
                cell.sessions,
                cell.last_session,
                cell.last_way,
                cell.swings,
                u8::from(cell.settled),
                cell.asked,
                cell.readings
            ));
        }
        text
    }

    /// Keep it. Best effort: a session is not stopped by a full disk.
    pub fn save(&self) {
        let Some(file) = &self.file else {
            return;
        };
        if let Some(folder) = file.parent() {
            let _ = std::fs::create_dir_all(folder);
        }
        let _ = std::fs::write(file, self.text());
    }

    /// A session starts. `holds` gives each cell's value now. A cell
    /// that is not as it was last left was changed somewhere else (a
    /// tune loaded with the maker's software, say), so what is
    /// remembered of it no longer describes it and is dropped. Returns
    /// how many cells that was.
    pub fn begin(&mut self, when: &str, holds: &BTreeMap<Site, f64>) -> usize {
        self.end();
        let before = self.cells.len();
        self.cells.retain(|site, cell| {
            holds
                .get(site)
                .is_some_and(|now| (now - cell.last).abs() < SAME)
        });
        let number = self.sessions.last().map_or(0, |last| last.number) + 1;
        self.current = Some(Current {
            log: Session {
                number,
                when: when.to_owned(),
                ..Session::default()
            },
            before: self.cells.clone(),
            ..Current::default()
        });
        before - self.cells.len()
    }

    /// The session wrote `after` where the cell held `before`.
    pub fn wrote(&mut self, site: Site, before: f64, after: f64) {
        let Some(current) = &mut self.current else {
            return;
        };
        let number = current.log.number;
        let found = *current.found.entry(site).or_insert(before);
        current.moved.insert(site);
        let cell = self.cells.entry(site).or_insert(Cell {
            first: before,
            last: before,
            sessions: 0,
            last_session: 0,
            last_way: 0,
            swings: 0,
            settled: false,
            asked: 0.0,
            readings: 0,
        });
        // Which way this session has taken the cell from where it found
        // it. A session that ends up where it began is no move at all.
        let way: i8 = match after - found {
            moved if moved > SAME => 1,
            moved if moved < -SAME => -1,
            _ => 0,
        };
        if cell.last_session != number {
            // The first write of this session: was the one before the
            // other way?
            cell.sessions += 1;
            if cell.last_way != 0 && way != 0 && way != cell.last_way {
                cell.swings += 1;
            }
            cell.last_session = number;
            cell.last_way = way;
        } else if way != 0 {
            cell.last_way = way;
        }
        cell.last = after;
        cell.settled = false;
        current.log.moved = current.moved.len();
        if found != 0.0 {
            current.log.most = current.log.most.max(((after / found - 1.0) * 100.0).abs());
        }
    }

    /// What a cell's readings ask for now, with `readings` of them since
    /// it last changed; `enough` when that is as many as the tuner asks
    /// for, and `least` the smallest correction worth a write. `holds`
    /// is the cell's value. A cell with enough readings that asks for
    /// next to nothing is settled, moved or not.
    pub fn heard(
        &mut self,
        site: Site,
        holds: f64,
        asked: f64,
        readings: usize,
        enough: bool,
        least: f64,
    ) {
        if self.current.is_none() || !asked.is_finite() {
            return;
        }
        if !enough && !self.cells.contains_key(&site) {
            return;
        }
        let cell = self.cells.entry(site).or_insert(Cell {
            first: holds,
            last: holds,
            sessions: 0,
            last_session: 0,
            last_way: 0,
            swings: 0,
            settled: false,
            asked,
            readings,
        });
        cell.asked = asked;
        cell.readings = readings;
        if enough {
            cell.settled = asked.abs() < least;
        }
    }

    /// The engine's temperatures just now, for the session's log.
    pub fn conditions(&mut self, coolant: Option<f64>, air: Option<f64>) {
        if let Some(current) = &mut self.current {
            widen(&mut current.log.coolant, coolant);
            widen(&mut current.log.air, air);
        }
    }

    /// The session is over: it joins the log if it moved anything.
    pub fn end(&mut self) {
        if let Some(current) = self.current.take()
            && current.log.moved > 0
        {
            self.sessions.push(current.log);
        }
        self.save();
    }

    /// The ECU was put back as it was before the session: what the
    /// session did to its cells never happened.
    pub fn undo(&mut self) {
        if let Some(current) = &mut self.current {
            self.cells.clone_from(&current.before);
            current.found.clear();
            current.moved.clear();
            current.log.moved = 0;
            current.log.most = 0.0;
        }
        self.save();
    }

    /// The sessions, the one going on last, newest last.
    pub fn log(&self) -> Vec<&Session> {
        self.sessions
            .iter()
            .chain(self.current.iter().map(|current| &current.log))
            .filter(|session| session.moved > 0)
            .collect()
    }

    /// What is remembered of a cell that now holds `now`. A cell that is
    /// not as it was last left was changed somewhere else, and what is
    /// remembered is of a value that is no longer there.
    pub fn known(&self, site: Site, now: f64) -> Option<&Cell> {
        self.cells
            .get(&site)
            .filter(|cell| (cell.last - now).abs() < SAME)
    }

    pub fn standing(&self, site: Site, now: f64) -> Standing {
        match self.known(site, now) {
            None => Standing::NeverVisited,
            Some(cell) if cell.swings >= SWINGING_AT => Standing::Swinging,
            Some(cell) if cell.settled => Standing::Settled,
            Some(_) => Standing::StillMoving,
        }
    }

    /// How far a cell is from where it was first seen, in percent.
    pub fn moved(&self, site: Site, now: f64) -> Option<f64> {
        let cell = self.known(site, now)?;
        (cell.first != 0.0).then(|| (cell.last / cell.first - 1.0) * 100.0)
    }

    /// Whether a session is going on.
    pub fn in_session(&self) -> bool {
        self.current.is_some()
    }

    pub fn file(&self) -> Option<&Path> {
        self.file.as_deref()
    }

    /// Forget everything about this table, and the file with it.
    pub fn forget(&mut self) {
        if let Some(file) = &self.file {
            let _ = std::fs::remove_file(file);
        }
        let in_session = self.current.is_some();
        self.cells.clear();
        self.sessions.clear();
        if in_session {
            self.current = Some(Current {
                log: Session {
                    number: 1,
                    when: self
                        .current
                        .take()
                        .map(|current| current.log.when)
                        .unwrap_or_default(),
                    ..Session::default()
                },
                ..Current::default()
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn holds(values: &[f64]) -> BTreeMap<Site, f64> {
        values
            .iter()
            .enumerate()
            .map(|(at, value)| ([at as u64, 0, 0], *value))
            .collect()
    }

    #[test]
    fn a_cell_is_remembered_across_sessions_and_marked_when_it_keeps_swinging() {
        let folder = std::env::temp_dir().join(format!("unitune-memory-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let file = file_for(&folder, " [fe80::1%17]:5555 ", "Engine.Efficiency.Value");
        assert_eq!(
            file.file_name().unwrap(),
            "fe80--1 Engine-Efficiency-Value.txt",
            "the adapter it was reached through is not part of the ECU"
        );
        let mut memory = Memory::open(file.clone());
        assert!(memory.is_empty());
        assert_eq!(memory.standing([0, 0, 0], 60.0), Standing::NeverVisited);

        // The first session takes cell 0 up in two goes and finds cell 1
        // right as it is.
        assert_eq!(memory.begin("one", &holds(&[60.0, 70.0, 80.0])), 0);
        memory.conditions(Some(80.0), Some(30.0));
        memory.conditions(Some(88.0), None);
        memory.wrote([0, 0, 0], 60.0, 63.0);
        memory.wrote([0, 0, 0], 63.0, 66.0);
        memory.heard([0, 0, 0], 66.0, 0.4, 60, true, 1.0);
        memory.heard([1, 0, 0], 70.0, -0.3, 80, true, 1.0);
        // Too few readings in a cell never seen is not a visit.
        memory.heard([2, 0, 0], 80.0, 5.0, 3, false, 1.0);
        memory.end();
        assert_eq!(memory.standing([0, 0, 0], 66.0), Standing::Settled);
        assert_eq!(
            memory.standing([0, 0, 0], 60.0),
            Standing::NeverVisited,
            "a cell that is not as it was left is not the cell remembered"
        );
        assert_eq!(memory.standing([1, 0, 0], 70.0), Standing::Settled);
        assert_eq!(memory.standing([2, 0, 0], 80.0), Standing::NeverVisited);
        assert!((memory.moved([0, 0, 0], 66.0).unwrap() - 10.0).abs() < 1e-9);
        assert_eq!(memory.moved([1, 0, 0], 70.0), Some(0.0));
        let log = memory.log();
        assert_eq!((log.len(), log[0].number, log[0].moved), (1, 1, 1));
        assert!((log[0].most - 10.0).abs() < 1e-9);
        assert_eq!(log[0].coolant, Some((80.0, 88.0)));
        assert_eq!(log[0].air, Some((30.0, 30.0)));

        // It is all still there when the file is opened again.
        let mut memory = Memory::open(file.clone());
        assert_eq!(memory.cells.len(), 2);
        assert_eq!(memory.cells[&[0, 0, 0]].sessions, 1);
        assert_eq!(memory.log().len(), 1);

        // Down in the second session, up in the third: two reversals.
        memory.begin("two", &holds(&[66.0, 70.0, 80.0]));
        memory.wrote([0, 0, 0], 66.0, 63.0);
        assert_eq!(memory.standing([0, 0, 0], 63.0), Standing::StillMoving);
        memory.begin("three", &holds(&[63.0, 70.0, 80.0]));
        memory.wrote([0, 0, 0], 63.0, 65.0);
        memory.end();
        assert_eq!(memory.cells[&[0, 0, 0]].swings, 2);
        assert_eq!(memory.standing([0, 0, 0], 65.0), Standing::Swinging);
        assert_eq!(memory.cells[&[0, 0, 0]].sessions, 3);
        assert_eq!(memory.log().len(), 3);

        // A session that moves nothing is not logged.
        memory.begin("four", &holds(&[65.0, 70.0, 80.0]));
        memory.end();
        assert_eq!(memory.log().len(), 3);

        // A cell changed somewhere else is no longer the cell remembered.
        let dropped = memory.begin("five", &holds(&[72.0, 70.0, 80.0]));
        assert_eq!(dropped, 1);
        assert_eq!(memory.standing([0, 0, 0], 72.0), Standing::NeverVisited);
        assert_eq!(memory.standing([1, 0, 0], 70.0), Standing::Settled);
        // Putting the ECU back undoes what the session did.
        memory.wrote([1, 0, 0], 70.0, 73.0);
        assert_eq!(memory.standing([1, 0, 0], 73.0), Standing::StillMoving);
        memory.undo();
        assert_eq!(memory.standing([1, 0, 0], 70.0), Standing::Settled);
        assert_eq!(memory.log().len(), 3);
        memory.forget();
        assert!(memory.cells.is_empty() && memory.log().is_empty());
        assert!(memory.in_session() && !file.exists());
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_damaged_line_is_left_out_and_the_rest_is_read() {
        let folder = std::env::temp_dir().join(format!("unitune-memory-b-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&folder);
        let file = folder.join("m.txt");
        std::fs::write(
            &file,
            "unitune auto tune memory 1\nsession|2|then|3|4.50|70.0..90.0|\nnonsense\ncell|1 2 0|60|66|1|2|1|0|1|0.40|55\ncell|x|1\n",
        )
        .unwrap();
        let memory = Memory::open(file);
        assert_eq!(memory.sessions.len(), 1);
        assert_eq!(memory.sessions[0].coolant, Some((70.0, 90.0)));
        assert_eq!(memory.sessions[0].air, None);
        assert_eq!(memory.cells.len(), 1);
        assert!(memory.cells[&[1, 2, 0]].settled);
        let _ = std::fs::remove_dir_all(&folder);
    }
}
