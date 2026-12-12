//! A live connection to an ECU, run on its own thread so the screen never
//! waits on the network. No GUI dependency.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        mpsc::{Receiver, Sender, TryRecvError},
    },
    time::{Duration, Instant},
};

use ecuworkbench_core::ecu::{
    Fetched, TuneDocument,
    live::{CAPTURE_EXTENSION, LiveChannel, LiveLink, LiveOptions, Recorder},
};

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Idle,
    Connecting,
    Connected,
    /// The connection ended, by choice or not; the text says why.
    Ended(String),
}

/// A recording in progress or just finished.
#[derive(Debug, Clone, PartialEq)]
pub struct Recording {
    pub path: PathBuf,
    pub began: Instant,
    /// Seconds recorded; fixed once the recording stops.
    pub seconds: f64,
    pub bytes: u64,
    pub running: bool,
    pub problem: String,
}

/// A line of text the ECU sent of its own accord.
#[derive(Debug, Clone, PartialEq)]
pub struct Said {
    /// Seconds since the connection began.
    pub seconds: f64,
    pub text: String,
    /// Meant for the tuner, such as a warning the tune raises, rather than
    /// the ECU's own housekeeping.
    pub for_tuner: bool,
}

/// Most of the ECU's lines kept for the screen; the oldest go first.
const MAX_SAID: usize = 300;

/// What the connection thread shares with the screen.
#[derive(Debug)]
pub struct Shared {
    pub status: Status,
    pub channels: Vec<LiveChannel>,
    /// The newest value of each channel; NaN until one arrives.
    pub latest: Vec<f32>,
    pub blocks: u64,
    pub values: u64,
    /// When data last arrived.
    pub heard: Option<Instant>,
    /// The conversation with the ECU.
    pub notes: Vec<String>,
    /// What the ECU has said in its own words, oldest first.
    pub said: Vec<Said>,
    pub recording: Option<Recording>,
    /// The alarms being watched for, and for each the value that trips it
    /// right now, if it is tripped.
    pub alarms: Vec<crate::watch::Alarm>,
    pub tripped: Vec<Option<f32>>,
    /// How many markers have gone into the current recording.
    pub markers: u32,
    /// Set while the ECU has gone quiet and the connection is being made
    /// again: since when.
    pub lost: Option<Instant>,
    /// How many times the connection has been made again.
    pub reconnects: u32,
    /// Channels whose every value is kept in memory, for reviewing a table
    /// while still connected.
    pub keep: BTreeSet<usize>,
    /// What has been kept: for each channel, when each value arrived and
    /// the value.
    pub kept: BTreeMap<usize, (Vec<f64>, Vec<f32>)>,
    /// Say an alarm aloud when it trips, as well as sounding the tone.
    pub spoken: bool,
    /// Channels being graphed on the Live screen, and for each every
    /// value of the last [`GRAPH_SECONDS`]: when it arrived, and the value.
    pub graphed: BTreeSet<usize>,
    pub traces: BTreeMap<usize, (VecDeque<f64>, VecDeque<f32>)>,
    /// Moments worth a line on the graphs: a marker, a send to the ECU.
    pub marks: VecDeque<(f64, String)>,
}

enum Command {
    Record(PathBuf, String),
    Marker(String),
    StopRecording,
    Disconnect,
    /// Change values in the ECU on this connection: the change, where
    /// the answer goes, and what to call it in the recording.
    Change(Box<ecuworkbench_core::ecu::Change>, Reading, &'static str),
    /// Read what the ECU holds of what can be sent to it, for this tune.
    Look(Arc<dyn TuneDocument>, Reading),
    /// Have the ECU save what it holds now.
    Keep(Box<ecuworkbench_core::ecu::Keep>, Saving),
}

/// Where the answer to a save in the ECU is left: what the ECU said, or
/// why it did not go through, and the conversation.
type Saving = Arc<Mutex<Option<(Result<ecuworkbench_core::ecu::Kept, String>, Vec<String>)>>>;

/// How long the tail behind the live point on a table lasts.
pub const TAIL_SECONDS: f64 = 12.0;
/// How long a trend line looks back.
pub const TREND_SECONDS: f64 = 30.0;
/// How far back the Live screen's graphs can look.
pub const GRAPH_SECONDS: f64 = 600.0;
/// The stretches of time the graphs offer to show, in seconds.
pub const GRAPH_SPANS: [f64; 5] = [10.0, 30.0, 60.0, 300.0, 600.0];
/// How long a search for the ECU listens for an answer.
const SEARCH_FOR: std::time::Duration = std::time::Duration::from_millis(2500);
/// Where a search's answer lands: each ECU's name and address.
type Found = Arc<Mutex<Option<Vec<(String, String)>>>>;
/// Where the values read out of an ECU land, or why they could not be
/// read, with the conversation that was had.
type Reading = Arc<Mutex<Option<(Result<Read, String>, Vec<String>)>>>;
/// What was read out of an ECU and, when no tune was open, the file that
/// says what each value is, to open as the tune.
pub type Read = (Option<PathBuf>, Fetched);

/// Read an ECU with no tune open: the first kind of ECU that can, wins.
fn read_whole(address: &str, shelf: &[PathBuf], notes: &mut Vec<String>) -> Result<Read, String> {
    let registry = ecuworkbench_core::ecu::AdapterRegistry::builtin();
    let mut refusals = Vec::new();
    for adapter in registry.adapters() {
        let endings = adapter.shelved();
        if endings.is_empty() {
            continue;
        }
        let files: Vec<&PathBuf> = shelf
            .iter()
            .filter(|file| {
                let name = file.to_string_lossy().to_ascii_lowercase();
                endings
                    .iter()
                    .any(|ending| name.ends_with(&format!(".{ending}")))
            })
            .collect();
        let names: Vec<String> = files
            .iter()
            .map(|file| {
                file.file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default()
            })
            .collect();
        let read = |index: usize| std::fs::read(files[index]).ok();
        let shelf = ecuworkbench_core::ecu::Shelf {
            names: &names,
            read: &read,
        };
        match adapter.live_fetch_whole(address, &shelf, notes) {
            Ok((index, fetched)) => return Ok((Some(files[index].clone()), fetched)),
            Err(error) => refusals.push(error.to_string()),
        }
    }
    if refusals.is_empty() {
        refusals.push("No kind of ECU here can be read with no tune open yet.".to_owned());
    }
    Err(refusals.join(" "))
}

pub struct Live {
    pub address: String,
    /// A search for the ECU that is still looking; its answer lands here.
    search: Option<Found>,
    /// The ECUs the last search found, each as its name and address, and
    /// what to say about that search.
    pub found: Vec<(String, String)>,
    pub found_note: String,
    /// The ECU's values being read out; the answer lands here.
    fetch: Option<Reading>,
    saving: Option<Saving>,
    /// The answer awaited is from a change made on the live connection.
    fetch_on_the_connection: bool,
    pub rate: f64,
    pub shared: Arc<Mutex<Shared>>,
    commands: Option<Sender<Command>>,
    /// Keeps a stand-in ECU alive while it is in use.
    pretend: Option<Box<dyn Send>>,
    pub query: String,
    /// Channel names kept at the top with a trend line.
    pub pinned: BTreeSet<String>,
    /// Recent values of the pinned channels, sampled by the screen.
    pub trends: BTreeMap<String, VecDeque<(f64, f32)>>,
    pub show_notes: bool,
    /// Channels worked out from others. Changes take effect at the next
    /// connection, since a connection's channel list is fixed.
    pub calculated: Vec<crate::watch::Calculated>,
    /// Show the big driving gauges in place of the channel list.
    pub driving: bool,
    /// Show the pinned channels as graphs, as the Logs screen draws a
    /// log, in place of tiles; and how many seconds they show.
    pub graphs: bool,
    pub graph_span: f64,
    /// Show the key-on sensor check.
    pub sensor_check: bool,
    /// What the next marker will say.
    pub marker_note: String,
    alarms_file: Option<PathBuf>,
    calculated_file: Option<PathBuf>,
    /// Names of the channels kept in memory from the moment of
    /// connecting, each as its words in lower case.
    pub usual: Vec<Vec<String>>,
    /// Keep the cell the engine is in on screen while tracing a table.
    pub follow: bool,
    /// Where the live point has been on the traced table: when, and its
    /// place across and down.
    pub trail: VecDeque<(f64, f64, f64)>,
    trail_of: Option<String>,
    /// The channels found for the last table traced, across and down.
    traced: Option<(String, [Option<usize>; 2])>,
    began: Instant,
    settings_file: Option<PathBuf>,
    pinned_file: Option<PathBuf>,
}

const USUAL_PINS: [&str; 6] = [
    "Engine Speed",
    "Inlet Manifold Pressure",
    "Exhaust Lambda",
    "Throttle Position",
    "Coolant Temperature",
    "Fuel Mixture Aim",
];

impl Live {
    pub fn new(config_directory: Option<&Path>) -> Self {
        let settings_file = config_directory.map(|directory| directory.join("live.txt"));
        let pinned_file = config_directory.map(|directory| directory.join("live-pinned.txt"));
        let alarms_file = config_directory.map(|directory| directory.join("alarms.txt"));
        let calculated_file = config_directory.map(|directory| directory.join("calculated.txt"));
        let saved = settings_file
            .as_deref()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .unwrap_or_default();
        let mut lines = saved.lines();
        let address = lines.next().unwrap_or_default().trim().to_owned();
        let rate = lines
            .next()
            .and_then(|line| line.trim().parse().ok())
            .unwrap_or(20.0);
        let spoken = lines.next().is_some_and(|line| line.trim() == "spoken");
        let pinned = pinned_file
            .as_deref()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| {
                text.lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_else(|| USUAL_PINS.iter().map(|name| (*name).to_owned()).collect());
        Self {
            address,
            search: None,
            found: Vec::new(),
            found_note: String::new(),
            fetch: None,
            saving: None,
            fetch_on_the_connection: false,
            rate,
            shared: Arc::new(Mutex::new(Shared {
                status: Status::Idle,
                channels: Vec::new(),
                latest: Vec::new(),
                blocks: 0,
                values: 0,
                heard: None,
                notes: Vec::new(),
                said: Vec::new(),
                recording: None,
                alarms: alarms_file
                    .as_deref()
                    .map(crate::watch::load_alarms)
                    .unwrap_or_default(),
                tripped: Vec::new(),
                markers: 0,
                lost: None,
                reconnects: 0,
                keep: BTreeSet::new(),
                kept: BTreeMap::new(),
                spoken,
                graphed: BTreeSet::new(),
                traces: BTreeMap::new(),
                marks: VecDeque::new(),
            })),
            commands: None,
            pretend: None,
            query: String::new(),
            pinned,
            trends: BTreeMap::new(),
            show_notes: false,
            calculated: calculated_file
                .as_deref()
                .and_then(crate::watch::load_calculated)
                .unwrap_or_else(crate::watch::usual_calculated),
            driving: false,
            graphs: true,
            graph_span: 30.0,
            sensor_check: false,
            marker_note: String::new(),
            alarms_file,
            calculated_file,
            usual: Vec::new(),
            follow: true,
            trail: VecDeque::new(),
            trail_of: None,
            traced: None,
            began: Instant::now(),
            settings_file,
            pinned_file,
        }
    }

    fn save(file: &Option<PathBuf>, text: String) {
        if let Some(file) = file {
            let _ = file
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(file, text));
        }
    }

    /// The address, the rate, and whether alarms are spoken: a line each.
    fn save_settings(&self) {
        let spoken = if self.spoken() { "spoken" } else { "silent" };
        Self::save(
            &self.settings_file,
            format!("{}\n{}\n{spoken}\n", self.address.trim(), self.rate),
        );
    }

    /// Whether an alarm is said aloud when it trips.
    pub fn spoken(&self) -> bool {
        self.shared.lock().expect("live state").spoken
    }

    pub fn set_spoken(&mut self, spoken: bool) {
        self.shared.lock().expect("live state").spoken = spoken;
        self.save_settings();
    }

    pub fn status(&self) -> Status {
        self.shared.lock().expect("live state").status.clone()
    }

    pub fn is_busy(&self) -> bool {
        matches!(self.status(), Status::Connecting | Status::Connected)
    }

    /// Start connecting in the background. Does nothing while a connection
    /// is already up or on its way.
    /// Look for the ECU on the cables plugged into this computer. The
    /// answer comes a couple of seconds later, through [`Self::searching`].
    pub fn find(&mut self, document: Arc<dyn TuneDocument>) {
        if self.search.is_some() {
            return;
        }
        let answer: Found = Arc::new(Mutex::new(None));
        self.search = Some(Arc::clone(&answer));
        self.found.clear();
        self.found_note.clear();
        std::thread::spawn(move || {
            let found = document.live_find(SEARCH_FOR);
            *answer.lock().expect("search answer") = Some(found);
        });
    }

    /// Whether a search is still looking. Call it each time the screen
    /// is drawn: it also takes a finished search's answer.
    pub fn searching(&mut self) -> bool {
        let Some(search) = &self.search else {
            return false;
        };
        let Some(found) = search.lock().expect("search answer").take() else {
            return true;
        };
        self.search = None;
        self.take_found(found);
        false
    }

    /// One ECU found is the one meant; several are left to choose from.
    pub fn take_found(&mut self, found: Vec<(String, String)>) {
        self.found_note = match found.as_slice() {
            [] => {
                "No ECU answered. Check the lead and that the ECU has power, or type its address."
                    .to_owned()
            }
            [(name, address)] => {
                self.address = address.clone();
                self.save_settings();
                format!("Found {name}.")
            }
            several => format!("{} ECUs answered. Choose one.", several.len()),
        };
        self.found = found;
    }

    /// Read the values the ECU holds now. Nothing in the ECU is changed.
    /// The answer comes through [`Self::fetched`].
    pub fn fetch(&mut self, document: Arc<dyn TuneDocument>) {
        if self.fetch.is_some() || self.is_busy() {
            return;
        }
        let answer: Reading = Arc::new(Mutex::new(None));
        self.fetch = Some(Arc::clone(&answer));
        let address = self.address.trim().to_owned();
        self.save_settings();
        std::thread::spawn(move || {
            let mut notes = Vec::new();
            let read = document
                .live_fetch(&address, &mut notes)
                .map(|fetched| (None, fetched))
                .map_err(|error| error.to_string());
            *answer.lock().expect("fetch answer") = Some((read, notes));
        });
    }

    /// Write staged values to the running ECU, or with `earlier` put back
    /// what an earlier send changed. Connected, it is done on the live
    /// connection; otherwise a connection is made for it. `holds` is what
    /// the ECU holds now when earlier sends have not been opened as the
    /// tune. The answer comes as a read does, through [`Self::fetched`].
    pub fn send(
        &mut self,
        document: Arc<dyn TuneDocument>,
        drafts: Vec<ecuworkbench_core::ecu::TableDraft>,
        earlier: Option<Vec<u8>>,
        holds: Option<Vec<u8>>,
    ) {
        if self.fetch.is_some() {
            return;
        }
        let answer: Reading = Arc::new(Mutex::new(None));
        // Connected: the change is made on that connection, so the live
        // data and a recording carry on through it.
        if self.status() == Status::Connected
            && let Some(commands) = &self.commands
        {
            let what = if earlier.is_some() {
                "Put the ECU back"
            } else {
                "Sent to the ECU"
            };
            match document.live_change(&drafts, earlier.as_deref(), holds.as_deref()) {
                Ok(change) => {
                    let _ =
                        commands.send(Command::Change(Box::new(change), Arc::clone(&answer), what));
                }
                Err(error) => {
                    *answer.lock().expect("send answer") = Some((Err(error.message), Vec::new()));
                }
            }
            self.fetch = Some(answer);
            self.fetch_on_the_connection = true;
            return;
        }
        let was_busy = self.is_busy();
        self.disconnect();
        self.fetch = Some(Arc::clone(&answer));
        self.fetch_on_the_connection = false;
        let address = self.address.trim().to_owned();
        self.save_settings();
        std::thread::spawn(move || {
            if was_busy {
                // Let the live connection say goodbye first.
                std::thread::sleep(std::time::Duration::from_millis(800));
            }
            let mut notes = Vec::new();
            let sent = match &earlier {
                Some(earlier) => document.live_put_back(&address, earlier, &mut notes),
                None => document.live_send(&address, &drafts, &mut notes),
            };
            let sent = sent
                .map(|fetched| (None, fetched))
                .map_err(|error| error.to_string());
            *answer.lock().expect("send answer") = Some((sent, notes));
        });
    }

    /// Read from the running ECU, on the live connection, the values a
    /// send can change, to see what it holds now. False when there is no
    /// connection to read on. The answer comes through [`Self::fetched`].
    pub fn look(&mut self, document: Arc<dyn TuneDocument>) -> bool {
        if self.fetch.is_some() || self.status() != Status::Connected {
            return false;
        }
        let Some(commands) = &self.commands else {
            return false;
        };
        let answer: Reading = Arc::new(Mutex::new(None));
        let _ = commands.send(Command::Look(document, Arc::clone(&answer)));
        self.fetch = Some(answer);
        self.fetch_on_the_connection = true;
        true
    }

    /// Have the connected ECU save what it holds now in its permanent
    /// memory. False when there is no connection to ask it on.
    pub fn save_in_the_ecu(&mut self, keep: ecuworkbench_core::ecu::Keep) -> bool {
        if self.is_fetching() || self.status() != Status::Connected {
            return false;
        }
        let Some(commands) = &self.commands else {
            return false;
        };
        let answer: Saving = Arc::new(Mutex::new(None));
        let _ = commands.send(Command::Keep(Box::new(keep), Arc::clone(&answer)));
        self.saving = Some(answer);
        true
    }

    /// What came of a save in the ECU, once, when it has finished.
    pub fn kept(&mut self) -> Option<Result<ecuworkbench_core::ecu::Kept, String>> {
        let (outcome, notes) = self.saving.as_ref()?.lock().expect("save answer").take()?;
        self.saving = None;
        let mut shared = self.shared.lock().expect("live state");
        for note in notes {
            add_note(&mut shared.notes, note);
        }
        Some(outcome)
    }

    /// The moment of the newest reading kept for the review, on the
    /// clock its readings are timed by.
    pub fn newest_kept(&self) -> Option<f64> {
        let shared = self.shared.lock().expect("live state");
        shared
            .kept
            .values()
            .filter_map(|(times, _)| times.last().copied())
            .reduce(f64::max)
    }

    /// What the first live channel with one of these names reads just
    /// now. Names in lower case, the likeliest first.
    pub fn reads_now(&self, names: &[&str]) -> Option<f64> {
        let shared = self.shared.lock().expect("live state");
        names.iter().find_map(|name| {
            shared
                .channels
                .iter()
                .zip(&shared.latest)
                .find(|(channel, value)| channel.name.to_lowercase() == *name && value.is_finite())
                .map(|(_, value)| f64::from(*value))
        })
    }

    /// Whether the ECU says, just now, that its closed-loop fuel control
    /// is not running. `None` when it does not say either way.
    pub fn closed_loop_is_off(&self) -> Option<bool> {
        let shared = self.shared.lock().expect("live state");
        shared
            .channels
            .iter()
            .zip(&shared.latest)
            .filter_map(|(channel, value)| {
                let name = channel.name.to_lowercase();
                if !(name.contains("closed loop") && name.contains("enable")) {
                    return None;
                }
                let running = channel.states.iter().find(|(_, state)| {
                    ["enabled", "on", "active", "running"].contains(&state.to_lowercase().as_str())
                })?;
                value.is_finite().then(|| {
                    (
                        channel.name.len(),
                        (f64::from(*value) - running.0 as f64).abs() > 0.01,
                    )
                })
            })
            .min()
            .map(|(_, off)| off)
    }

    /// Why a change should not be made to the ECU by itself just now:
    /// knock control is pulling timing, or (when asked to mind them) a
    /// warning is on.
    pub fn hold_off(&self, mind_knock: bool, mind_warnings: bool) -> Option<String> {
        let shared = self.shared.lock().expect("live state");
        for (channel, value) in shared.channels.iter().zip(&shared.latest) {
            let name = channel.name.to_lowercase();
            if !value.is_finite() {
                continue;
            }
            if mind_knock
                && crate::review::is_knock_pull(&channel.name)
                && channel.states.is_empty()
                && value.abs() > 0.05
            {
                return Some("knock control is pulling timing".to_owned());
            }
            if mind_warnings && name.contains("warning") && !channel.states.is_empty() {
                let state = crate::ui_live::reads(channel, *value).to_lowercase();
                if ["active", "limit", "on", "tripped", "fault", "warning"]
                    .contains(&state.as_str())
                {
                    return Some(format!("{} is on", channel.name));
                }
            }
        }
        None
    }

    /// The same with no tune open: each kind of ECU that can be read that
    /// way asks the ECU what it runs and looks through `shelf`, the files
    /// kept for this, for the one that describes it.
    pub fn fetch_whole(&mut self, shelf: Vec<PathBuf>) {
        if self.fetch.is_some() || self.is_busy() {
            return;
        }
        let answer: Reading = Arc::new(Mutex::new(None));
        self.fetch = Some(Arc::clone(&answer));
        let address = self.address.trim().to_owned();
        self.save_settings();
        std::thread::spawn(move || {
            let mut notes = Vec::new();
            let read = read_whole(&address, &shelf, &mut notes);
            *answer.lock().expect("fetch answer") = Some((read, notes));
        });
    }

    /// Look for any kind of ECU on the cables, with no tune open.
    pub fn find_any(&mut self) {
        if self.search.is_some() {
            return;
        }
        let answer: Found = Arc::new(Mutex::new(None));
        self.search = Some(Arc::clone(&answer));
        self.found.clear();
        self.found_note.clear();
        std::thread::spawn(move || {
            let registry = ecuworkbench_core::ecu::AdapterRegistry::builtin();
            let found = registry
                .adapters()
                .flat_map(|adapter| adapter.live_find(SEARCH_FOR))
                .collect();
            *answer.lock().expect("search answer") = Some(found);
        });
    }

    /// Whether the ECU's values are still being read.
    pub fn is_fetching(&self) -> bool {
        self.fetch.is_some() || self.saving.is_some()
    }

    /// The values read out of the ECU, once, when the reading has
    /// finished. The conversation is kept for "Connection details".
    pub fn fetched(&mut self) -> Option<Result<Read, String>> {
        let (read, notes) = self.fetch.as_ref()?.lock().expect("fetch answer").take()?;
        self.fetch = None;
        // A change made on the live connection adds to what is on screen.
        if std::mem::take(&mut self.fetch_on_the_connection) {
            let mut shared = self.shared.lock().expect("live state");
            for note in notes {
                add_note(&mut shared.notes, note);
            }
            return Some(read);
        }
        // Kept beside the settings as well: connecting afterwards clears
        // the notes on screen.
        if let Some(file) = &self.settings_file {
            let _ = std::fs::write(file.with_file_name("last-fetch.txt"), notes.join("\r\n"));
        }
        let mut shared = self.shared.lock().expect("live state");
        shared.notes.clear();
        for note in notes {
            add_note(&mut shared.notes, note);
        }
        Some(read)
    }

    pub fn connect(&mut self, document: Arc<dyn TuneDocument>) {
        if self.is_busy() {
            return;
        }
        self.save_settings();
        self.start(document, self.address.clone());
    }

    /// Start a stand-in ECU on this computer and connect to it.
    pub fn connect_pretend(&mut self, document: Arc<dyn TuneDocument>) {
        if self.is_busy() {
            return;
        }
        match document.live_pretend() {
            Ok((address, keep)) => {
                self.pretend = Some(keep);
                self.start(document, address);
            }
            Err(error) => {
                self.shared.lock().expect("live state").status = Status::Ended(error.message);
            }
        }
    }

    fn start(&mut self, document: Arc<dyn TuneDocument>, address: String) {
        let options = LiveOptions {
            address,
            max_rate_hz: self.rate,
        };
        let (sender, receiver) = std::sync::mpsc::channel();
        self.commands = Some(sender);
        self.trends.clear();
        self.began = Instant::now();
        {
            let mut shared = self.shared.lock().expect("live state");
            shared.status = Status::Connecting;
            shared.channels.clear();
            shared.latest.clear();
            shared.notes.clear();
            shared.said.clear();
            shared.recording = None;
            shared.tripped.clear();
            shared.markers = 0;
            shared.lost = None;
            shared.reconnects = 0;
            shared.keep.clear();
            shared.kept.clear();
            shared.traces.clear();
            shared.marks.clear();
            shared.blocks = 0;
            shared.values = 0;
            shared.heard = None;
        }
        let shared = Arc::clone(&self.shared);
        let usual = self.usual.clone();
        let calculated = self.calculated.clone();
        std::thread::spawn(move || {
            run(
                document.as_ref(),
                &options,
                &shared,
                &receiver,
                &usual,
                &calculated,
            );
        });
    }

    pub fn disconnect(&mut self) {
        if let Some(commands) = self.commands.take() {
            let _ = commands.send(Command::Disconnect);
        }
        self.pretend = None;
    }

    /// Start recording to a new file in `folder`, named after the tune.
    /// Returns the file's path.
    pub fn record(&mut self, folder: &Path, tune_name: &str) -> Result<PathBuf, String> {
        std::fs::create_dir_all(folder)
            .map_err(|error| format!("Cannot make {}: {error}", folder.display()))?;
        let stem = Path::new(tune_name)
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .filter(|stem| !stem.is_empty())
            .unwrap_or_else(|| "live".to_owned());
        let path = (1..10_000)
            .map(|number| folder.join(format!("{stem} live {number:03}.{CAPTURE_EXTENSION}")))
            .find(|path| !path.exists())
            .ok_or("That folder is full of recordings.")?;
        let commands = self.commands.as_ref().ok_or("Connect to the ECU first.")?;
        commands
            .send(Command::Record(path.clone(), tune_name.to_owned()))
            .map_err(|_| "The connection has ended.".to_owned())?;
        Ok(path)
    }

    /// Drop a marker into the recording at this moment.
    pub fn mark(&mut self, text: &str) {
        if let Some(commands) = &self.commands {
            let _ = commands.send(Command::Marker(text.trim().to_owned()));
        }
    }

    /// Whether a recording is running right now.
    pub fn is_recording(&self) -> bool {
        self.shared
            .lock()
            .expect("live state")
            .recording
            .as_ref()
            .is_some_and(|recording| recording.running)
    }

    /// Change the alarms and remember them.
    pub fn set_alarms(&mut self, alarms: Vec<crate::watch::Alarm>) {
        if let Some(file) = &self.alarms_file {
            crate::watch::save_alarms(file, &alarms);
        }
        self.shared.lock().expect("live state").alarms = alarms;
    }

    pub fn alarms(&self) -> Vec<crate::watch::Alarm> {
        self.shared.lock().expect("live state").alarms.clone()
    }

    /// The alarms tripped right now: what each watches for and the value.
    pub fn tripped(&self) -> Vec<(String, f32)> {
        let shared = self.shared.lock().expect("live state");
        if shared.status != Status::Connected {
            return Vec::new();
        }
        shared
            .alarms
            .iter()
            .zip(&shared.tripped)
            .filter_map(|(alarm, value)| Some((alarm.words(), (*value)?)))
            .collect()
    }

    /// Remember the calculated channels as they are now.
    pub fn save_calculated(&self) {
        if let Some(file) = &self.calculated_file {
            crate::watch::save_calculated(file, &self.calculated);
        }
    }

    pub fn stop_recording(&mut self) {
        if let Some(commands) = &self.commands {
            let _ = commands.send(Command::StopRecording);
        }
    }

    pub fn toggle_pin(&mut self, name: &str) {
        if !self.pinned.remove(name) {
            self.pinned.insert(name.to_owned());
        }
        self.trends.remove(name);
        let text: String = self.pinned.iter().map(|name| format!("{name}\n")).collect();
        Self::save(&self.pinned_file, text);
    }

    /// Note the pinned channels' newest values for their trend lines.
    /// Called once a frame by the screen.
    pub fn sample_trends(&mut self) {
        let now = self.began.elapsed().as_secs_f64();
        let mut shared = self.shared.lock().expect("live state");
        if shared.status != Status::Connected {
            return;
        }
        // The pinned channels are the ones graphed: the worker keeps
        // their every value from here on.
        let graphed: BTreeSet<usize> = shared
            .channels
            .iter()
            .enumerate()
            .filter(|(_, channel)| self.pinned.contains(&channel.name))
            .map(|(index, _)| index)
            .collect();
        if shared.graphed != graphed {
            shared.traces.retain(|channel, _| graphed.contains(channel));
            shared.graphed = graphed;
        }
        for (channel, value) in shared.channels.iter().zip(&shared.latest) {
            if !self.pinned.contains(&channel.name) {
                continue;
            }
            let trend = self.trends.entry(channel.name.clone()).or_default();
            if trend.back().is_none_or(|(at, _)| now - at >= 0.04) {
                trend.push_back((now, *value));
            }
            while trend
                .front()
                .is_some_and(|(at, _)| now - at > TREND_SECONDS)
            {
                trend.pop_front();
            }
        }
    }

    /// Seconds since this connection was started, on the trend lines' clock.
    pub fn clock(&self) -> f64 {
        self.began.elapsed().as_secs_f64()
    }
}

/// Where the engine is on a table right now. A place is a position along
/// the axis in stored order: 2.5 is half way between the third and fourth
/// headings.
#[derive(Debug, Clone, PartialEq)]
pub struct TablePoint {
    /// Across: the live value and its place, when a channel matches the axis.
    pub x: Option<(f32, f64)>,
    pub y: Option<(f32, f64)>,
}

/// The place of a value along an axis' headings, held at the ends. `None`
/// when the headings are not numbers that run one way.
pub fn place_on_axis(labels: &[String], value: f64) -> Option<f64> {
    let numbers: Vec<f64> = labels
        .iter()
        .map(|label| label.trim().parse::<f64>().ok().filter(|n| n.is_finite()))
        .collect::<Option<_>>()?;
    let (first, last) = (*numbers.first()?, *numbers.last()?);
    if numbers.len() == 1 {
        return Some(0.0);
    }
    let rising = last > first;
    let ordered = numbers.windows(2).all(|pair| {
        if rising {
            pair[1] > pair[0]
        } else {
            pair[1] < pair[0]
        }
    });
    if !ordered || !value.is_finite() {
        return None;
    }
    let before = |edge: f64| if rising { value <= edge } else { value >= edge };
    if before(first) {
        return Some(0.0);
    }
    for (index, pair) in numbers.windows(2).enumerate() {
        if before(pair[1]) {
            return Some(index as f64 + (value - pair[0]) / (pair[1] - pair[0]));
        }
    }
    Some((numbers.len() - 1) as f64)
}

fn name_words(name: &str) -> Vec<String> {
    name.to_lowercase()
        .split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The live channel an axis reads from: the same name and the same unit.
fn channel_for(channels: &[LiveChannel], axis: &ecuworkbench_core::ecu::Axis) -> Option<usize> {
    // The ECU's own files naming the channel beats matching by name.
    if let Some(named) = &axis.channel {
        return channels.iter().position(|channel| channel.name == *named);
    }
    let wanted = name_words(&axis.name);
    if wanted.is_empty() {
        return None;
    }
    channels.iter().position(|channel| {
        name_words(&channel.name) == wanted && channel.unit.eq_ignore_ascii_case(&axis.unit)
    })
}

impl Live {
    /// Where the engine is on this table, while connected and when the
    /// ECU sends channels named like the table's axes.
    pub fn table_point(&mut self, table: &ecuworkbench_core::ecu::Table) -> Option<TablePoint> {
        use ecuworkbench_core::ecu::AxisRole;
        let shared = self.shared.lock().expect("live state");
        if shared.status != Status::Connected {
            return None;
        }
        let key = format!("{} {}", table.summary.id, shared.channels.len());
        let axis = |role| table.axes.iter().find(|axis| axis.role == role);
        let found = match &self.traced {
            Some((known, found)) if *known == key => *found,
            _ => {
                let found = [AxisRole::X, AxisRole::Y]
                    .map(|role| axis(role).and_then(|axis| channel_for(&shared.channels, axis)));
                self.traced = Some((key, found));
                found
            }
        };
        let read = |channel: Option<usize>, role| {
            let value = *shared.latest.get(channel?)?;
            let place = place_on_axis(&axis(role)?.labels, f64::from(value))?;
            Some((value, place))
        };
        let point = TablePoint {
            x: read(found[0], AxisRole::X),
            y: read(found[1], AxisRole::Y),
        };
        drop(shared);
        // Remember where it has been, for the tail drawn behind it.
        let now = self.began.elapsed().as_secs_f64();
        if self.trail_of.as_deref() != self.traced.as_ref().map(|(key, _)| key.as_str()) {
            self.trail.clear();
            self.trail_of = self.traced.as_ref().map(|(key, _)| key.clone());
        }
        if let (Some((_, x)), Some((_, y))) = (point.x, point.y) {
            let moved = self
                .trail
                .back()
                .is_none_or(|(_, was_x, was_y)| (was_x - x).abs() + (was_y - y).abs() > 0.01);
            if moved {
                self.trail.push_back((now, x, y));
            }
        }
        while self
            .trail
            .front()
            .is_some_and(|(at, _, _)| now - at > TAIL_SECONDS)
        {
            self.trail.pop_front();
        }
        (point.x.is_some() || point.y.is_some()).then_some(point)
    }
}

impl Live {
    /// What has been kept in memory so far, as a recording the Review
    /// screen can read, with a number that changes when more has arrived.
    pub fn kept_capture(&self) -> Option<(ecuworkbench_core::ecu::live::Capture, u64)> {
        use ecuworkbench_core::ecu::live::{Capture, CaptureGroup};
        let shared = self.shared.lock().expect("live state");
        if shared.channels.is_empty() {
            return None;
        }
        let groups: Vec<CaptureGroup> = shared
            .kept
            .iter()
            .filter(|(_, (times, _))| !times.is_empty())
            .map(|(channel, (times, values))| CaptureGroup {
                first: *channel,
                width: 1,
                seconds: times.clone(),
                values: values.clone(),
            })
            .collect();
        let first = groups
            .iter()
            .filter_map(|group| group.seconds.first().copied())
            .fold(f64::INFINITY, f64::min);
        let last = groups
            .iter()
            .filter_map(|group| group.seconds.last().copied())
            .fold(0.0, f64::max);
        let count: usize = groups.iter().map(|group| group.seconds.len()).sum();
        (last > first).then(|| {
            (
                Capture {
                    markers: shared.marks.iter().cloned().collect(),
                    source: "live".to_owned(),
                    channels: shared.channels.clone(),
                    groups,
                    duration: last,
                    cut_short: false,
                },
                count as u64,
            )
        })
    }

    /// Also keep these channels from now on.
    pub fn keep(&mut self, channels: impl IntoIterator<Item = usize>) {
        self.shared
            .lock()
            .expect("live state")
            .keep
            .extend(channels);
    }

    /// Forget what has been kept and start again from now.
    pub fn forget_kept(&mut self) {
        self.shared.lock().expect("live state").kept.clear();
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.disconnect();
    }
}

fn finish(recorder: Option<(Recorder, PathBuf)>, shared: &Mutex<Shared>) {
    let Some((recorder, _)) = recorder else {
        return;
    };
    let bytes = recorder.written;
    let result = recorder.finish();
    let mut shared = shared.lock().expect("live state");
    if let Some(recording) = &mut shared.recording {
        recording.running = false;
        recording.bytes = bytes;
        recording.seconds = recording.began.elapsed().as_secs_f64();
        if let Err(error) = result {
            recording.problem = error.message;
        }
    }
}

/// The channel with exactly these words for a name, else the first whose
/// name has them all.
pub fn find_channel(channels: &[LiveChannel], wanted: &[String]) -> Option<usize> {
    let named: Vec<Vec<String>> = channels
        .iter()
        .map(|channel| name_words(&channel.name))
        .collect();
    named.iter().position(|name| name == wanted).or_else(|| {
        named
            .iter()
            .position(|name| wanted.iter().all(|word| name.contains(word)))
    })
}

fn run(
    document: &dyn TuneDocument,
    options: &LiveOptions,
    shared: &Mutex<Shared>,
    commands: &Receiver<Command>,
    usual: &[Vec<String>],
    calculated: &[crate::watch::Calculated],
) {
    // Windows stays awake for as long as this connection runs.
    let _awake = crate::awake::Awake::new();
    let mut notes = Vec::new();
    let connected = document.live_connect(options, &mut notes);
    let mut link: Box<dyn LiveLink> = match connected {
        Ok(link) => link,
        Err(error) => {
            let mut shared = shared.lock().expect("live state");
            shared.notes = notes;
            shared.status = Status::Ended(error.message);
            return;
        }
    };
    // What the ECU sends, then the channels worked out from those.
    let sent = link.channels().to_vec();
    let names: Vec<String> = sent.iter().map(|channel| channel.name.clone()).collect();
    let mut formulas: Vec<(crate::watch::Formula, Vec<Option<usize>>)> = Vec::new();
    let mut all = sent.clone();
    // Exhaust temperatures in several places get their spread worked out
    // without being asked, unless the tuner has a channel of that name.
    let spread = crate::watch::exhaust_spread(&names, &|_| true).filter(|spread| {
        !calculated
            .iter()
            .any(|one| one.name.eq_ignore_ascii_case(&spread.name))
    });
    for one in calculated.iter().chain(&spread) {
        match crate::watch::Formula::read(&one.formula) {
            Ok(formula) => {
                let found: Vec<Option<usize>> = formula
                    .channels
                    .iter()
                    .map(|name| crate::watch::channel_named(&names, name))
                    .collect();
                for (name, found) in formula.channels.iter().zip(&found) {
                    if found.is_none() {
                        notes.push(format!(
                            "Calculated channel \"{}\": the ECU sends no channel named \"{name}\".",
                            one.name
                        ));
                    }
                }
                formulas.push((formula, found));
                all.push(LiveChannel {
                    name: one.name.clone(),
                    unit: one.unit.clone(),
                    rate_hz: CALCULATED_HZ,
                    states: Vec::new(),
                });
            }
            Err(problem) => notes.push(format!(
                "Calculated channel \"{}\" is left out: {problem}",
                one.name
            )),
        }
    }
    let all_names: Vec<String> = all.iter().map(|channel| channel.name.clone()).collect();
    let count = sent.len();
    {
        let mut shared = shared.lock().expect("live state");
        shared.notes = notes;
        shared.channels = all.clone();
        shared.latest = vec![f32::NAN; all.len()];
        shared.keep = usual
            .iter()
            .filter_map(|wanted| find_channel(&all, wanted))
            .collect();
        shared.status = Status::Connected;
    }
    let mut latest = vec![f32::NAN; all.len()];
    let mut worked_out = Instant::now();
    let mut watched: Vec<crate::watch::Alarm> = Vec::new();
    let mut armed: Vec<crate::watch::Armed> = Vec::new();
    let mut was_tripped: Vec<bool> = Vec::new();
    let mut beeped = Instant::now();
    let mut recorder: Option<(Recorder, PathBuf)> = None;
    // The file itself, to have the computer put it on the disk now and then.
    let mut on_disk: Option<std::fs::File> = None;
    let mut flushed = Instant::now();
    let mut synced = Instant::now();
    // Time runs from the first connection, across any reconnection.
    let began = Instant::now();
    let mut offset = 0.0;
    let mut newest = 0.0f64;
    let mut heard = Instant::now();
    let mut lost: Option<Instant> = None;
    let mut tried = Instant::now();
    // The battery is looked at once a minute, and warned about once.
    let mut battery_looked = Instant::now() - Duration::from_secs(60);
    let mut battery_warned = false;
    let mut ended = "Disconnected.".to_owned();
    'connection: loop {
        loop {
            match commands.try_recv() {
                Ok(Command::Record(path, source)) => {
                    finish(recorder.take(), shared);
                    let made = std::fs::File::create_new(&path)
                        .map_err(|error| format!("Cannot make {}: {error}", path.display()))
                        .and_then(|file| {
                            on_disk = file.try_clone().ok();
                            let out = Box::new(std::io::BufWriter::new(file));
                            Recorder::new(out, &source, &all).map_err(|error| error.message)
                        });
                    let mut recording = Recording {
                        path: path.clone(),
                        began: Instant::now(),
                        seconds: 0.0,
                        bytes: 0,
                        running: made.is_ok(),
                        problem: String::new(),
                    };
                    match made {
                        Ok(made) => recorder = Some((made, path)),
                        Err(problem) => recording.problem = problem,
                    }
                    let mut shared = shared.lock().expect("live state");
                    shared.recording = Some(recording);
                    shared.markers = 0;
                }
                Ok(Command::Marker(text)) => {
                    if let Some((recorder, _)) = &mut recorder {
                        let number = {
                            let mut shared = shared.lock().expect("live state");
                            shared.markers += 1;
                            shared.markers
                        };
                        let text = if text.is_empty() {
                            format!("Marker {number}")
                        } else {
                            text
                        };
                        let _ = recorder.marker(newest, &text);
                        shared
                            .lock()
                            .expect("live state")
                            .marks
                            .push_back((newest, text));
                    }
                }
                Ok(Command::StopRecording) => finish(recorder.take(), shared),
                Ok(Command::Look(open, answer)) => {
                    let mut notes = Vec::new();
                    let seen = if lost.is_some() {
                        Err("The ECU is not answering just now.".to_owned())
                    } else {
                        open.live_look()
                            .and_then(|(first, length)| link.holds(first, length, &mut notes))
                            .and_then(|bytes| open.live_seen(&bytes))
                            .map_err(|error| error.message)
                    };
                    heard = Instant::now();
                    *answer.lock().expect("look answer") =
                        Some((seen.map(|fetched| (None, fetched)), notes));
                }
                Ok(Command::Change(change, answer, what)) => {
                    let mut notes = Vec::new();
                    let outcome = if lost.is_some() {
                        Err("The ECU is not answering just now. Nothing was written.".to_owned())
                    } else {
                        link.change(&change.places, &mut notes)
                            .map_err(|error| error.message)
                    };
                    // The moment goes into the recording, so what the
                    // engine did next can be seen against it.
                    let text = match (&outcome, change.places.len()) {
                        (Ok(()), 1) => format!("{what}: one value"),
                        (Ok(()), many) => format!("{what}: {many} values"),
                        (Err(_), _) => format!("{what}: it did not go through"),
                    };
                    if let Some((recorder, _)) = &mut recorder {
                        let _ = recorder.marker(newest, &text);
                    }
                    // And onto the Live screen's graphs, recording or not.
                    shared
                        .lock()
                        .expect("live state")
                        .marks
                        .push_back((newest, text));
                    // Whatever happened, the ECU has been heard from or
                    // will be found gone by the next read.
                    heard = Instant::now();
                    let change = *change;
                    *answer.lock().expect("send answer") =
                        Some((outcome.map(|()| (None, change.then)), notes));
                }
                Ok(Command::Keep(keep, answer)) => {
                    let mut notes = Vec::new();
                    let outcome = if lost.is_some() {
                        Err("The ECU is not answering just now. Nothing was saved.".to_owned())
                    } else {
                        link.keep(&keep, &mut notes).map_err(|error| error.message)
                    };
                    let text = match &outcome {
                        Ok(_) => "Saved in the ECU",
                        Err(_) => "Save in the ECU: it did not go through",
                    };
                    if let Some((recorder, _)) = &mut recorder {
                        let _ = recorder.marker(newest, text);
                    }
                    shared
                        .lock()
                        .expect("live state")
                        .marks
                        .push_back((newest, text.to_owned()));
                    heard = Instant::now();
                    *answer.lock().expect("save answer") = Some((outcome, notes));
                }
                Ok(Command::Disconnect) | Err(TryRecvError::Disconnected) => break 'connection,
                Err(TryRecvError::Empty) => break,
            }
        }
        // The ECU has gone quiet (ignition off, a loose lead): keep trying
        // to set the stream up again. A recording stays open and carries on
        // in the same file when the ECU is back.
        if let Some(since) = lost {
            if tried.elapsed() < RETRY_EVERY {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            tried = Instant::now();
            let mut notes = Vec::new();
            match document.live_connect(options, &mut notes) {
                Ok(again) if again.channels() == sent.as_slice() => {
                    link = again;
                    // Never earlier than what has already been recorded.
                    offset = began.elapsed().as_secs_f64().max(newest + 0.001);
                    heard = Instant::now();
                    lost = None;
                    let mut shared = shared.lock().expect("live state");
                    shared.lost = None;
                    shared.reconnects += 1;
                    add_note(
                        &mut shared.notes,
                        format!(
                            "Reconnected after {:.0} s without the ECU.",
                            since.elapsed().as_secs_f64()
                        ),
                    );
                }
                Ok(mut other) => {
                    other.close();
                    ended = "The ECU came back with a different list of channels. Connect again."
                        .to_owned();
                    break;
                }
                Err(_) => {}
            }
            continue;
        }
        let (mut blocks, mut values) = (0u64, 0u64);
        let mut failed = None;
        let (keep, graphed) = {
            let shared = shared.lock().expect("live state");
            (shared.keep.clone(), shared.graphed.clone())
        };
        let mut kept: Vec<(usize, f64, f32)> = Vec::new();
        let mut drawn: Vec<(usize, f64, f32)> = Vec::new();
        let read = link.read(Duration::from_millis(25), &mut |seconds, first, block| {
            let seconds = seconds + offset;
            newest = newest.max(seconds);
            latest[first..first + block.len()].copy_from_slice(block);
            blocks += 1;
            values += block.len() as u64;
            for channel in keep.range(first..first + block.len()) {
                kept.push((*channel, seconds, block[channel - first]));
            }
            for channel in graphed.range(first..first + block.len()) {
                drawn.push((*channel, seconds, block[channel - first]));
            }
            if let Some((recorder, _)) = &mut recorder
                && failed.is_none()
                && let Err(error) = recorder.block(seconds, first, block)
            {
                failed = Some(error.message);
            }
        });
        // What the ECU has said in its own words. Every line goes into the
        // recording as a marker, the tuner's own labelled apart.
        let said: Vec<Said> = link
            .said()
            .into_iter()
            .map(|line| Said {
                seconds: newest,
                text: line.text,
                for_tuner: line.for_tuner,
            })
            .collect();
        if let Some((recorder, _)) = &mut recorder {
            for line in &said {
                let label = if line.for_tuner {
                    "ECU"
                } else {
                    "ECU (housekeeping)"
                };
                let _ = recorder.marker(newest, &format!("{label}: {}", line.text));
            }
        }
        // The calculated channels, a few times a second, as one more block.
        if blocks > 0
            && !formulas.is_empty()
            && worked_out.elapsed().as_secs_f64() >= 1.0 / CALCULATED_HZ
        {
            worked_out = Instant::now();
            let values: Vec<f32> = formulas
                .iter()
                .map(|(formula, found)| {
                    formula
                        .work_out(&|index| found[index].map_or(f32::NAN, |channel| latest[channel]))
                })
                .collect();
            latest[count..].copy_from_slice(&values);
            for channel in keep.range(count..) {
                kept.push((*channel, newest, values[channel - count]));
            }
            for channel in graphed.range(count..) {
                drawn.push((*channel, newest, values[channel - count]));
            }
            if let Some((recorder, _)) = &mut recorder
                && failed.is_none()
                && let Err(error) = recorder.block(newest, count, &values)
            {
                failed = Some(error.message);
            }
        }
        // Alarms: which are tripped now, a marker and a note when one
        // starts, and a tone each second while any is.
        let (wanted, spoken) = {
            let shared = shared.lock().expect("live state");
            (shared.alarms.clone(), shared.spoken)
        };
        if wanted != watched {
            armed = wanted
                .iter()
                .map(|alarm| crate::watch::Armed::new(alarm, &all_names))
                .collect();
            was_tripped = vec![false; armed.len()];
            watched = wanted;
        }
        let tripped: Vec<Option<f32>> = armed.iter().map(|alarm| alarm.tripped(&latest)).collect();
        let mut started = Vec::new();
        let mut to_say = Vec::new();
        if battery_looked.elapsed() >= Duration::from_secs(60) {
            battery_looked = Instant::now();
            let level = crate::awake::on_battery();
            if !crate::awake::is_low(level) {
                battery_warned = false;
            } else if !battery_warned {
                battery_warned = true;
                started.push(format!(
                    "Battery is at {}% and not charging: plug the computer in.",
                    level.unwrap_or(0)
                ));
            }
        }
        for (index, value) in tripped.iter().enumerate() {
            if let Some(value) = value
                && !was_tripped[index]
            {
                let size = if value.abs() >= 100.0 { 0 } else { 2 };
                started.push(format!(
                    "Alarm: {} ({value:.size$})",
                    watched[index].words()
                ));
                to_say.push(watched[index].limit.words());
            }
            was_tripped[index] = value.is_some();
        }
        // Said once as it trips, all that tripped together in one breath.
        if spoken && !to_say.is_empty() {
            crate::watch::speak(&to_say.join(". "));
        }
        if let Some((recorder, _)) = &mut recorder {
            for text in &started {
                let _ = recorder.marker(newest, text);
            }
        }
        if tripped.iter().any(Option::is_some)
            && (!started.is_empty() || beeped.elapsed() >= Duration::from_secs(1))
        {
            beeped = Instant::now();
            crate::watch::beep();
        }
        // Once a second, push what has been recorded out to the file, so a
        // crash loses a second at most. Every five, have the computer put it
        // on the disk, for a flat battery or a pulled plug.
        if let Some((recorder, _)) = &mut recorder
            && failed.is_none()
            && flushed.elapsed() >= Duration::from_secs(1)
        {
            flushed = Instant::now();
            if let Err(error) = recorder.flush() {
                failed = Some(error.message);
            } else if synced.elapsed() >= Duration::from_secs(5) {
                synced = Instant::now();
                if let Some(file) = &on_disk {
                    let _ = file.sync_data();
                }
            }
        }
        if let Some(problem) = failed {
            finish(recorder.take(), shared);
            if let Some(recording) = &mut shared.lock().expect("live state").recording {
                recording.problem = problem;
            }
        }
        let mut shared = shared.lock().expect("live state");
        shared.tripped = tripped;
        for text in started {
            add_note(&mut shared.notes, text);
        }
        for line in said {
            add_note(&mut shared.notes, format!("The ECU says: {}", line.text));
            if shared.said.len() >= MAX_SAID {
                shared.said.drain(..MAX_SAID / 3);
            }
            shared.said.push(line);
        }
        if blocks > 0 {
            heard = Instant::now();
            shared.latest.copy_from_slice(&latest);
            shared.blocks += blocks;
            shared.values += values;
            shared.heard = Some(heard);
        }
        for (channel, seconds, value) in kept {
            let (times, values) = shared.kept.entry(channel).or_default();
            times.push(seconds);
            values.push(value);
        }
        for (channel, seconds, value) in drawn {
            let (times, values) = shared.traces.entry(channel).or_default();
            times.push_back(seconds);
            values.push_back(value);
            while times
                .front()
                .is_some_and(|first| seconds - first > GRAPH_SECONDS)
            {
                times.pop_front();
                values.pop_front();
            }
        }
        while shared
            .marks
            .front()
            .is_some_and(|(at, _)| newest - at > GRAPH_SECONDS)
        {
            shared.marks.pop_front();
        }
        if let (Some(recording), Some((recorder, _))) = (&mut shared.recording, &recorder) {
            recording.bytes = recorder.written;
            recording.seconds = recording.began.elapsed().as_secs_f64();
        }
        let why = match read {
            Err(error) => Some(error.message),
            Ok(()) if heard.elapsed() >= QUIET_FOR => Some(format!(
                "Nothing from the ECU for {} seconds.",
                QUIET_FOR.as_secs()
            )),
            Ok(()) => None,
        };
        if let Some(why) = why {
            add_note(&mut shared.notes, format!("{why} Trying to reconnect."));
            shared.lost = Some(heard);
            drop(shared);
            lost = Some(heard);
            link.close();
            // Try straight away, then at intervals.
            tried = Instant::now() - RETRY_EVERY;
        }
    }
    finish(recorder.take(), shared);
    link.close();
    let mut shared = shared.lock().expect("live state");
    shared.lost = None;
    shared.status = Status::Ended(ended);
}

/// How often the calculated channels are worked out, a second.
const CALCULATED_HZ: f64 = 10.0;
/// How long the ECU may say nothing before the connection is made again.
const QUIET_FOR: Duration = Duration::from_secs(3);
const RETRY_EVERY: Duration = Duration::from_secs(2);

/// Add to the conversation notes, dropping the oldest when there are many.
fn add_note(notes: &mut Vec<String>, note: String) {
    if notes.len() >= 600 {
        notes.drain(..200);
    }
    notes.push(note);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ecuworkbench_core::ecu::{EcuResult, live::Capture};

    #[test]
    fn one_ecu_found_fills_in_the_address_and_several_are_left_to_choose() {
        let mut live = Live::new(None);
        live.address = "typed before".to_owned();
        live.take_found(Vec::new());
        assert_eq!(live.address, "typed before");
        assert!(live.found_note.starts_with("No ECU answered."));
        let one = ("m1-1234".to_owned(), "fe80::1%7".to_owned());
        let two = ("m1-5678".to_owned(), "fe80::2%7".to_owned());
        live.take_found(vec![one.clone(), two.clone()]);
        assert_eq!(live.address, "typed before");
        assert_eq!(live.found_note, "2 ECUs answered. Choose one.");
        live.take_found(vec![one]);
        assert_eq!(live.address, "fe80::1%7");
        assert_eq!(live.found_note, "Found m1-1234.");
        // Nothing is looking, so there is nothing to wait for.
        assert!(!live.searching());
    }

    /// A plugin whose "ECU" sends a counter on two channels. Counts the
    /// connections made.
    #[derive(Default)]
    struct Fake(std::sync::atomic::AtomicUsize);

    struct FakeLink {
        channels: Vec<LiveChannel>,
        sent: f32,
        /// Fail after this many reads, as a pulled lead would.
        dies_after: Option<f32>,
    }

    impl LiveLink for FakeLink {
        fn channels(&self) -> &[LiveChannel] {
            &self.channels
        }
        fn read(
            &mut self,
            wait: Duration,
            sink: &mut dyn FnMut(f64, usize, &[f32]),
        ) -> EcuResult<()> {
            std::thread::sleep(wait.min(Duration::from_millis(5)));
            if self.dies_after.is_some_and(|limit| self.sent >= limit) {
                return Err(ecuworkbench_core::ecu::EcuError::unavailable(
                    "Lead pulled.",
                ));
            }
            self.sent += 1.0;
            sink(f64::from(self.sent) * 0.05, 0, &[self.sent, -self.sent]);
            Ok(())
        }
        fn close(&mut self) {}
        /// Its values are their own addresses.
        fn holds(&mut self, first: u32, length: usize, _: &mut Vec<String>) -> EcuResult<Vec<u8>> {
            Ok((first..first + length as u32).map(|at| at as u8).collect())
        }
        /// It takes a change of one value and refuses any other.
        fn change(
            &mut self,
            places: &[ecuworkbench_core::ecu::Place],
            notes: &mut Vec<String>,
        ) -> EcuResult<()> {
            notes.push(format!("asked to change {}", places.len()));
            match places.len() {
                1 => Ok(()),
                _ => Err(ecuworkbench_core::ecu::EcuError::unavailable("Refused.")),
            }
        }
        /// It saves a file of three bytes and refuses any other.
        fn keep(
            &mut self,
            keep: &ecuworkbench_core::ecu::Keep,
            notes: &mut Vec<String>,
        ) -> EcuResult<ecuworkbench_core::ecu::Kept> {
            notes.push(format!(
                "handed {} bytes",
                keep.file.as_ref().map_or(0, Vec::len)
            ));
            match keep.file.as_ref().map_or(0, Vec::len) {
                3 => Ok(ecuworkbench_core::ecu::Kept {
                    before: Some(2),
                    after: Some(0),
                    its_own_file: false,
                }),
                _ => Err(ecuworkbench_core::ecu::EcuError::unavailable("Refused.")),
            }
        }
        /// On its fortieth read this ECU raises a warning and notes
        /// something of its own.
        fn said(&mut self) -> Vec<ecuworkbench_core::ecu::live::Said> {
            if self.sent != 40.0 {
                return Vec::new();
            }
            vec![
                ecuworkbench_core::ecu::live::Said {
                    text: "Engine Oil Pressure Warning".to_owned(),
                    for_tuner: true,
                },
                ecuworkbench_core::ecu::live::Said {
                    text: "sync_isr(4855): t 125".to_owned(),
                    for_tuner: false,
                },
            ]
        }
    }

    impl TuneDocument for Fake {
        fn identity(&self) -> ecuworkbench_core::ecu::DocumentIdentity {
            unimplemented!()
        }
        fn capabilities(&self) -> ecuworkbench_core::ecu::Capabilities {
            unimplemented!()
        }
        fn tables(&self) -> Vec<ecuworkbench_core::ecu::TableSummary> {
            Vec::new()
        }
        fn table(
            &self,
            _: &ecuworkbench_core::ecu::TableId,
        ) -> EcuResult<ecuworkbench_core::ecu::Table> {
            unimplemented!()
        }
        fn normalize(
            &self,
            _: &ecuworkbench_core::ecu::TableId,
            _: ecuworkbench_core::ecu::Site,
            _: &str,
        ) -> EcuResult<String> {
            unimplemented!()
        }
        fn export_formats(&self) -> Vec<ecuworkbench_core::ecu::ExportFormat> {
            Vec::new()
        }
        fn export(
            &self,
            _: &str,
            _: &[ecuworkbench_core::ecu::TableDraft],
        ) -> EcuResult<ecuworkbench_core::ecu::ExportOutput> {
            unimplemented!()
        }
        fn live_look(&self) -> EcuResult<(u32, usize)> {
            Ok((3, 4))
        }
        fn live_seen(&self, bytes: &[u8]) -> EcuResult<ecuworkbench_core::ecu::Fetched> {
            Ok(ecuworkbench_core::ecu::Fetched {
                input: "memory",
                ending: "mem",
                bytes: bytes.to_vec(),
                remark: "Looked.".to_owned(),
                earlier: None,
                differing: 0,
            })
        }
        /// A change of as many values as there are drafts.
        fn live_change(
            &self,
            drafts: &[ecuworkbench_core::ecu::TableDraft],
            _: Option<&[u8]>,
            _: Option<&[u8]>,
        ) -> EcuResult<ecuworkbench_core::ecu::Change> {
            Ok(ecuworkbench_core::ecu::Change {
                places: vec![(0, [0; 4], [1; 4]); drafts.len()],
                then: ecuworkbench_core::ecu::Fetched {
                    input: "memory",
                    ending: "mem",
                    bytes: vec![7],
                    remark: "Wrote it.".to_owned(),
                    earlier: None,
                    differing: 1,
                },
            })
        }
        fn live_connect(
            &self,
            options: &LiveOptions,
            notes: &mut Vec<String>,
        ) -> EcuResult<Box<dyn LiveLink>> {
            notes.push(format!("asked for {}", options.address));
            if options.address == "nowhere" {
                return Err(ecuworkbench_core::ecu::EcuError::unavailable("No answer."));
            }
            let channel = |name: &str| LiveChannel {
                name: name.to_owned(),
                unit: "rpm".to_owned(),
                rate_hz: 20.0,
                states: Vec::new(),
            };
            // The address "flaky" loses its first connection part way.
            let first = self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0;
            Ok(Box::new(FakeLink {
                channels: vec![channel("Engine Speed"), channel("Other")],
                sent: 0.0,
                dies_after: (options.address == "flaky" && first).then_some(30.0),
            }))
        }
    }

    #[test]
    fn what_the_ecu_says_reaches_the_screen_and_the_recording() {
        let folder = std::env::temp_dir().join(format!("unitune-said-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let mut live = Live::new(None);
        live.address = "somewhere".into();
        live.connect(Arc::new(Fake::default()));
        wait_for(&live, |shared| shared.blocks >= 1);
        let path = live.record(&folder, "car.m1cfg").unwrap();
        wait_for(&live, |shared| shared.said.len() == 2);
        {
            let shared = live.shared.lock().unwrap();
            assert_eq!(shared.said[0].text, "Engine Oil Pressure Warning");
            assert!(shared.said[0].for_tuner);
            assert!(!shared.said[1].for_tuner);
            assert!(
                shared
                    .notes
                    .iter()
                    .any(|note| note == "The ECU says: Engine Oil Pressure Warning")
            );
        }
        live.disconnect();
        wait_for(&live, |shared| matches!(shared.status, Status::Ended(_)));
        let capture = Capture::read(std::fs::File::open(&path).unwrap()).unwrap();
        let said: Vec<&str> = capture
            .markers
            .iter()
            .map(|(_, text)| text.as_str())
            .collect();
        // Its warning and its own notes are both marked, told apart.
        assert_eq!(
            said,
            [
                "ECU: Engine Oil Pressure Warning",
                "ECU (housekeeping): sync_isr(4855): t 125"
            ]
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// A change is made on the connection that is streaming: nothing is
    /// dropped, and the recording marks the moment.
    #[test]
    fn a_change_is_made_on_the_live_connection_and_marked_in_the_recording() {
        let folder = std::env::temp_dir().join(format!("unitune-change-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let document = Arc::new(Fake::default());
        let draft = || ecuworkbench_core::ecu::TableDraft {
            table: ecuworkbench_core::ecu::TableId::new("fuel"),
            changes: Default::default(),
        };
        let mut live = Live::new(None);
        live.address = "somewhere".into();
        live.connect(document.clone());
        wait_for(&live, |shared| shared.blocks >= 1);
        let path = live.record(&folder, "car.m1cfg").unwrap();
        let answer = |live: &mut Live| loop {
            if let Some(answer) = live.fetched() {
                break answer;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        live.send(document.clone(), vec![draft()], None, None);
        let (_, fetched) = answer(&mut live).unwrap();
        assert_eq!(fetched.bytes, [7]);
        // What it holds is read on the same connection.
        assert!(live.look(document.clone()));
        let (_, seen) = answer(&mut live).unwrap();
        assert_eq!(seen.bytes, [3, 4, 5, 6]);
        // One the ECU refuses says so, and the connection stays.
        live.send(
            document.clone(),
            vec![draft(), draft()],
            Some(vec![0]),
            None,
        );
        assert_eq!(answer(&mut live).err().as_deref(), Some("Refused."));
        let before = live.shared.lock().unwrap().blocks;
        wait_for(&live, |shared| shared.blocks > before + 5);
        {
            let shared = live.shared.lock().unwrap();
            assert_eq!(shared.status, Status::Connected);
            assert_eq!(shared.reconnects, 0);
            // The first conversation is still there, with the two after.
            assert!(
                shared
                    .notes
                    .iter()
                    .any(|note| note == "asked for somewhere")
            );
            assert!(shared.notes.iter().any(|note| note == "asked to change 2"));
        }
        assert_eq!(document.0.load(std::sync::atomic::Ordering::Relaxed), 1);
        live.disconnect();
        wait_for(&live, |shared| matches!(shared.status, Status::Ended(_)));
        let capture = Capture::read(std::fs::File::open(&path).unwrap()).unwrap();
        // What this ECU says of its own accord, once it has run a
        // while, is marked too: not what is looked for here.
        let marked: Vec<&str> = capture
            .markers
            .iter()
            .map(|(_, text)| text.as_str())
            .filter(|text| !text.starts_with("ECU"))
            .collect();
        assert_eq!(
            marked,
            [
                "Sent to the ECU: one value",
                "Put the ECU back: it did not go through"
            ]
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// A save is asked of the ECU on the connection that is streaming,
    /// which carries on, and the recording marks the moment.
    #[test]
    fn a_save_in_the_ecu_is_asked_on_the_live_connection_and_marked() {
        let folder = std::env::temp_dir().join(format!("unitune-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let keep = |file: &[u8]| ecuworkbench_core::ecu::Keep {
            file: Some(file.to_vec()),
            serial: None,
        };
        let mut live = Live::new(None);
        // Not connected: nothing is asked.
        assert!(!live.save_in_the_ecu(keep(&[1, 2, 3])));
        live.address = "somewhere".into();
        live.connect(Arc::new(Fake::default()));
        wait_for(&live, |shared| shared.blocks >= 1);
        let path = live.record(&folder, "car.m1cfg").unwrap();
        let answer = |live: &mut Live| loop {
            if let Some(answer) = live.kept() {
                break answer;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(live.save_in_the_ecu(keep(&[1, 2, 3])));
        assert!(live.is_fetching());
        let kept = answer(&mut live).unwrap();
        assert_eq!((kept.before, kept.after), (Some(2), Some(0)));
        assert!(!live.is_fetching());
        assert!(live.save_in_the_ecu(keep(&[1])));
        assert_eq!(answer(&mut live).err().as_deref(), Some("Refused."));
        let before = live.shared.lock().unwrap().blocks;
        wait_for(&live, |shared| shared.blocks > before + 5);
        {
            let shared = live.shared.lock().unwrap();
            assert_eq!(shared.status, Status::Connected);
            assert_eq!(shared.reconnects, 0);
            assert!(shared.notes.iter().any(|note| note == "handed 3 bytes"));
        }
        live.disconnect();
        wait_for(&live, |shared| matches!(shared.status, Status::Ended(_)));
        let capture = Capture::read(std::fs::File::open(&path).unwrap()).unwrap();
        let marked: Vec<&str> = capture
            .markers
            .iter()
            .map(|(_, text)| text.as_str())
            .filter(|text| !text.starts_with("ECU"))
            .collect();
        assert_eq!(
            marked,
            ["Saved in the ECU", "Save in the ECU: it did not go through"]
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_lost_ecu_is_reconnected_and_the_recording_carries_on() {
        let folder = std::env::temp_dir().join(format!("unitune-relive-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let mut live = Live::new(None);
        live.address = "flaky".into();
        live.connect(Arc::new(Fake::default()));
        wait_for(&live, |shared| shared.blocks > 2);
        let path = live.record(&folder, "car.m1cfg").unwrap();
        wait_for(&live, |shared| {
            shared.reconnects == 1 && shared.lost.is_none()
        });
        let before = live.shared.lock().unwrap().blocks;
        wait_for(&live, |shared| shared.blocks > before + 5);
        assert_eq!(live.status(), Status::Connected);
        assert!(
            live.shared
                .lock()
                .unwrap()
                .notes
                .iter()
                .any(|note| note.contains("Reconnected")),
            "the notes say what happened"
        );
        live.disconnect();
        wait_for(&live, |shared| matches!(shared.status, Status::Ended(_)));
        let capture = Capture::read(std::fs::File::open(&path).unwrap()).unwrap();
        let times = &capture.groups[0].seconds;
        // How much was recorded before the loss depends on timing; what came
        // after the reconnection is certain to be there.
        assert!(times.len() > 5, "recording carried on in the one file");
        assert!(
            times.windows(2).all(|pair| pair[1] > pair[0]),
            "time keeps running forward across the gap"
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    fn wait_for(live: &Live, what: impl Fn(&Shared) -> bool) {
        let began = Instant::now();
        while began.elapsed() < Duration::from_secs(5) {
            if what(&live.shared.lock().unwrap()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out: {:?}", live.shared.lock().unwrap());
    }

    #[test]
    fn a_value_is_placed_between_the_headings_it_falls_between() {
        let labels = |values: &[&str]| values.iter().map(|v| (*v).to_owned()).collect::<Vec<_>>();
        let rising = labels(&["0", "1000", "2000", "4000"]);
        assert_eq!(place_on_axis(&rising, 1500.0), Some(1.5));
        assert_eq!(place_on_axis(&rising, 3000.0), Some(2.5));
        assert_eq!(place_on_axis(&rising, -50.0), Some(0.0));
        assert_eq!(place_on_axis(&rising, 9000.0), Some(3.0));
        let falling = labels(&["300", "200", "100"]);
        assert_eq!(place_on_axis(&falling, 250.0), Some(0.5));
        assert_eq!(place_on_axis(&falling, 20.0), Some(2.0));
        assert_eq!(place_on_axis(&labels(&["A", "B"]), 1.0), None);
        assert_eq!(place_on_axis(&labels(&["0", "5", "5"]), 1.0), None);
        assert_eq!(place_on_axis(&rising, f64::NAN), None);
    }

    #[test]
    fn a_connection_shows_values_records_them_and_ends_cleanly() {
        let folder = std::env::temp_dir().join(format!("unitune-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let mut live = Live::new(Some(&folder.join("settings")));
        assert_eq!(live.rate, 20.0);
        assert!(live.pinned.contains("Engine Speed"));
        assert!(
            live.record(&folder, "car.m1cfg").is_err(),
            "not connected yet"
        );

        live.address = "nowhere".into();
        live.connect(Arc::new(Fake::default()));
        wait_for(&live, |shared| matches!(shared.status, Status::Ended(_)));
        assert_eq!(live.status(), Status::Ended("No answer.".into()));
        assert_eq!(live.shared.lock().unwrap().notes, ["asked for nowhere"]);

        live.address = "10.0.0.5".into();
        live.usual = vec![vec!["engine".to_owned(), "speed".to_owned()]];
        live.calculated = vec![
            crate::watch::Calculated {
                name: "Sum".into(),
                unit: "x".into(),
                formula: "[Engine Speed] + [Other]".into(),
            },
            crate::watch::Calculated {
                name: "Broken".into(),
                unit: String::new(),
                formula: "[Engine Speed] +".into(),
            },
        ];
        live.set_alarms(vec![crate::watch::Alarm {
            enabled: true,
            limit: crate::watch::Limit {
                channel: "Engine Speed".into(),
                above: true,
                value: 60.0,
            },
            only_when: None,
        }]);
        live.connect(Arc::new(Fake::default()));
        wait_for(&live, |shared| shared.blocks > 3);
        {
            let shared = live.shared.lock().unwrap();
            assert_eq!(shared.status, Status::Connected);
            assert!(shared.latest[0] > 0.0 && shared.latest[1] < 0.0);
        }
        // The usual channels are kept from the start; others on request.
        let (capture, version) = live.kept_capture().unwrap();
        assert_eq!(
            capture.channels.len(),
            3,
            "the ECU's two and the one worked out"
        );
        assert_eq!(capture.channels[2].name, "Sum");
        assert!(
            live.shared
                .lock()
                .unwrap()
                .notes
                .iter()
                .any(|note| note.contains("Broken")),
            "a formula that cannot be read is left out and said so"
        );
        assert_eq!(capture.groups.len(), 1);
        assert_eq!(capture.groups[0].first, 0);
        assert!(capture.groups[0].values.iter().all(|value| *value > 0.0));
        live.keep([1]);
        wait_for(&live, |shared| shared.kept.contains_key(&1));
        wait_for(&live, |shared| shared.kept[&0].0.len() as u64 > version);
        assert!(live.kept_capture().unwrap().1 > version);
        live.forget_kept();
        assert!(live.shared.lock().unwrap().kept.len() <= 2);

        live.sample_trends();
        assert_eq!(live.trends["Engine Speed"].len(), 1);
        assert!(!live.trends.contains_key("Other"));
        // A pinned channel is graphed: every value from then on is kept
        // for the Live screen's graphs, and no other channel's.
        let graphed = live.shared.lock().unwrap().graphed.clone();
        assert_eq!(graphed.len(), 1);
        let pinned = *graphed.first().unwrap();
        wait_for(&live, |shared| {
            shared
                .traces
                .get(&pinned)
                .is_some_and(|(times, _)| times.len() > 5)
        });
        {
            let shared = live.shared.lock().unwrap();
            assert_eq!(shared.traces.len(), 1);
            let (times, values) = &shared.traces[&pinned];
            assert_eq!(times.len(), values.len());
            assert!(times.iter().zip(times.iter().skip(1)).all(|(a, b)| a <= b));
        }
        // Unpinned, its graph is let go.
        live.toggle_pin("Engine Speed");
        // The worker may be part way through adding a reading for it:
        // give it a moment to see the graph is gone.
        let began = Instant::now();
        loop {
            live.sample_trends();
            if live.shared.lock().unwrap().traces.is_empty() {
                break;
            }
            assert!(began.elapsed() < Duration::from_secs(5), "its graph stayed");
            std::thread::sleep(Duration::from_millis(10));
        }
        live.toggle_pin("Engine Speed");

        // The table's axes pick their channels by name and unit.
        let axis = |role, name: &str, unit: &str, labels: &[&str]| ecuworkbench_core::ecu::Axis {
            role,
            name: name.to_owned(),
            unit: unit.to_owned(),
            labels: labels.iter().map(|label| (*label).to_owned()).collect(),
            channel: None,
        };
        let mut table = ecuworkbench_core::ecu::Table {
            summary: ecuworkbench_core::ecu::TableSummary {
                single: false,
                id: ecuworkbench_core::ecu::TableId::new("ve"),
                name: "VE".into(),
                group: Vec::new(),
                unit: "%".into(),
                edit: ecuworkbench_core::ecu::EditPolicy::Editable,
            },
            axes: vec![
                axis(
                    ecuworkbench_core::ecu::AxisRole::X,
                    "Engine Speed",
                    "RPM",
                    &["0", "1000000"],
                ),
                axis(
                    ecuworkbench_core::ecu::AxisRole::Y,
                    "Engine Speed",
                    "kPa",
                    &["0", "100"],
                ),
            ],
            cells: Vec::new(),
            notes: Vec::new(),
        };
        let point = live.table_point(&table).unwrap();
        let (value, place) = point.x.unwrap();
        assert!(value > 0.0 && place > 0.0 && place < 1.0);
        assert_eq!(point.y, None, "a channel in another unit is not used");
        assert!(live.trail.is_empty(), "a tail needs both axes");
        table.axes[1].unit = "rpm".into();
        table.summary.id = ecuworkbench_core::ecu::TableId::new("ve with both");
        live.table_point(&table).unwrap();
        std::thread::sleep(Duration::from_millis(40));
        live.table_point(&table).unwrap();
        assert!(!live.trail.is_empty());
        table.axes.clear();
        table.summary.id = ecuworkbench_core::ecu::TableId::new("other");
        assert_eq!(live.table_point(&table), None);
        assert!(live.trail.is_empty(), "another table starts a new tail");

        let path = live.record(&folder, "car.m1cfg").unwrap();
        assert_eq!(path.file_name().unwrap(), "car live 001.unilog");
        wait_for(&live, |shared| {
            shared
                .recording
                .as_ref()
                .is_some_and(|r| r.running && r.bytes > 200)
        });
        assert!(live.is_recording());
        live.mark(" pull one ");
        live.mark("");
        wait_for(&live, |shared| shared.markers == 2);
        // The fake engine speed climbs by one a read; the alarm is at 60.
        wait_for(&live, |shared| {
            shared.tripped.first().is_some_and(Option::is_some)
        });
        assert_eq!(live.tripped()[0].0, "Engine Speed above 60");
        // On a slow machine the alarm may have tripped before the
        // recording began: let a few reads into it before it is stopped.
        let before = live.shared.lock().unwrap().blocks;
        wait_for(&live, |shared| shared.blocks > before + 3);
        live.stop_recording();
        wait_for(&live, |shared| {
            shared.recording.as_ref().is_some_and(|r| !r.running)
        });
        let capture = Capture::read(std::fs::File::open(&path).unwrap()).unwrap();
        assert_eq!(capture.source, "car.m1cfg");
        assert_eq!(capture.channels.len(), 3);
        let (sums, _) = capture.place(2).unwrap();
        assert!(sums.values.iter().all(|value| *value == 0.0), "x + -x");
        assert_eq!(capture.markers[0].1, "pull one");
        assert_eq!(capture.markers[1].1, "Marker 2");
        assert!(
            capture
                .markers
                .iter()
                .any(|(_, text)| text.starts_with("Alarm: Engine Speed above 60")),
            "{:?}",
            capture.markers
        );
        assert!(capture.groups[0].seconds.len() > 2);
        assert_eq!(
            live.record(&folder, "car.m1cfg")
                .unwrap()
                .file_name()
                .unwrap(),
            "car live 002.unilog"
        );

        live.disconnect();
        wait_for(&live, |shared| matches!(shared.status, Status::Ended(_)));
        let second = folder.join("car live 002.unilog");
        assert!(
            Capture::read(std::fs::File::open(second).unwrap()).is_ok(),
            "finished on disconnect"
        );

        // The address and rate are remembered.
        let again = Live::new(Some(&folder.join("settings")));
        assert_eq!(again.address, "10.0.0.5");
        let _ = std::fs::remove_dir_all(&folder);
    }
}
