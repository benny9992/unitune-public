//! Application state with no GUI dependency.
//!
//! Everything here goes through the shared ECU plugin interface. No function
//! in this module names a brand.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::OpenOptions,
    io::Write,
    path::{Path, PathBuf},
};

use ecuworkbench_core::ecu::{
    AdapterDescriptor, AdapterRegistry, AxisRole, Capabilities, DocumentIdentity, EditPolicy,
    InputSlot, Site, SourceBytes, Table, TableDraft, TableId, TableSummary, TuneDocument,
};

/// Largest input file this app will read into memory.
pub const MAX_INPUT_BYTES: u64 = 256 * 1024 * 1024;
/// Bytes of a file shown to plugins when working out which ECU it belongs to.
const DETECT_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Tune,
    Logs,
    Review,
    Io,
    Limits,
    Compare,
    Live,
    Setup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IoFilter {
    #[default]
    All,
    Inputs,
    Outputs,
}

/// What the I/O screen is showing.
#[derive(Debug, Clone, Default)]
pub struct IoView {
    pub filter: IoFilter,
    pub assigned_only: bool,
    pub query: String,
    /// The selected function's identity.
    pub selected: Option<String>,
    /// The highlighted pin, such as `A31`.
    pub pin: Option<String>,
    /// The selected function's choices, fetched once per selection.
    pub choices_for: Option<String>,
    pub choices: Vec<ecuworkbench_core::ecu::IoChoice>,
    /// Offer only inputs and outputs that have a connector pin.
    pub pins_only: bool,
}

/// Staged table values, by table and cell.
pub type Drafts = BTreeMap<TableId, BTreeMap<Site, String>>;

/// Everything an undo step puts back.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Snapshot {
    drafts: Drafts,
    io: BTreeMap<String, String>,
    /// The tuner's own values on the Review screen, and the table they
    /// belong to.
    table: Option<TableId>,
    review: BTreeMap<[u64; 2], String>,
}

#[derive(Debug, Default)]
struct History {
    last: Snapshot,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
}

/// Most steps kept for undo.
const HISTORY_STEPS: usize = 200;

/// One chosen input file for the selected ECU.
/// A copy of the tune kept each time it was saved, with what changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedVersion {
    /// When it was saved, as `2026-11-13 0554`.
    pub when: String,
    /// The kept copy.
    pub file: PathBuf,
    pub cells: usize,
    /// The tables and settings that were changed.
    pub changed: Vec<String>,
    pub note: String,
}

const SAVES_LIST: &str = "saved-versions.tsv";

fn read_saves(folder: &Path) -> Vec<SavedVersion> {
    std::fs::read_to_string(folder.join(SAVES_LIST))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            Some(SavedVersion {
                when: fields.next()?.to_owned(),
                file: folder.join(fields.next()?),
                cells: fields.next()?.parse().ok()?,
                changed: fields
                    .next()?
                    .split("; ")
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
                    .collect(),
                note: fields.next().unwrap_or_default().to_owned(),
            })
        })
        .filter(|saved| saved.file.is_file())
        .collect()
}

fn write_saves(folder: &Path, saves: &[SavedVersion]) -> std::io::Result<()> {
    let text: String = saves
        .iter()
        .map(|saved| {
            format!(
                "{}\t{}\t{}\t{}\t{}\n",
                saved.when,
                file_name(&saved.file),
                saved.cells,
                saved.changed.join("; "),
                saved.note.replace(['\t', '\n', '\r'], " ")
            )
        })
        .collect();
    std::fs::write(folder.join(SAVES_LIST), text)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChosenInput {
    pub key: &'static str,
    pub path: PathBuf,
}

pub struct Loaded {
    pub adapter: AdapterDescriptor,
    pub identity: DocumentIdentity,
    pub capabilities: Capabilities,
    pub tables: Vec<TableSummary>,
    pub tune_name: String,
    /// Inputs and outputs, when the ECU's plugin can read them.
    pub io: Option<ecuworkbench_core::ecu::IoMap>,
    document: std::sync::Arc<dyn TuneDocument>,
}

pub struct App {
    registry: AdapterRegistry,
    pub mode: Mode,
    /// Identifier of the ECU plugin chosen on the setup screen.
    pub adapter_id: Option<&'static str>,
    pub inputs: Vec<ChosenInput>,
    pub loaded: Option<Loaded>,
    pub selected: Option<TableId>,
    pub table: Option<Table>,
    pub table_error: String,
    /// The active cell: where a drag started and where typing goes.
    pub cell: Option<Site>,
    /// The opposite corner of the selected rectangle.
    pub corner: Option<Site>,
    /// Text being typed into the selection, before it is staged.
    pub editing: Option<String>,
    pub plane: u64,
    pub drafts: Drafts,
    pub favourites: BTreeSet<String>,
    pub collapsed: BTreeSet<String>,
    pub query: String,
    /// Whether the tree lists single-value settings beside the tables.
    pub show_settings: bool,
    pub details_open: bool,
    /// Whether the Tune screen shows the table as numbers, lines or a surface.
    pub table_view: crate::ui_surface::TableView,
    /// How the 3D surface is turned: around, then tilt, in radians.
    pub surface_turn: [f32; 2],
    pub message: String,
    pub error: String,
    /// Scale / Offset box: the multiply and add fields while it is open.
    pub scale: Option<(String, String)>,
    /// The open log, if any. Independent of the tune.
    pub log: Option<crate::logs::LogView>,
    /// A pull kept to compare others with. It outlives the log it came
    /// from, so a pull from another log can be laid over it.
    pub kept_run: Option<std::sync::Arc<crate::logs::Run>>,
    pub log_path: Option<PathBuf>,
    /// Saved sets of graphs, and the name being typed for a new one.
    pub layouts: Vec<crate::logtools::Layout>,
    pub layout_name: String,
    layouts_file: Option<PathBuf>,
    /// What the power estimate knows about the car.
    pub power: crate::logtools::PowerSettings,
    power_file: Option<PathBuf>,
    /// Playing the open log back on the Tune screen's table.
    pub replay: Replay,
    /// The tune's warnings and limits, for the Limits screen, and what
    /// they were last worked out from.
    pub limits: Vec<crate::limits::Group>,
    limits_for: Option<(String, Drafts)>,
    pub limits_query: String,
    pub limits_only_off: bool,
    /// Show what the ECU maker's files say the selected table is for.
    pub help_open: bool,
    /// "Send to the ECU" was pressed and waits for a yes.
    pub send_asked: bool,
    /// "Save in the ECU…" was pressed and is being asked a second time:
    /// what would be handed over.
    pub keep_asked: Option<std::sync::Arc<ecuworkbench_core::ecu::Keep>>,
    /// What the ECU held before the last send, for putting it back.
    pub put_back: Option<Vec<u8>>,
    /// A send or a put-back is on its way, not a read.
    sending: bool,
    /// The table on screen is being read afresh from the ECU.
    looking: bool,
    /// The live review applied to the ECU as it goes.
    pub auto: crate::auto::Auto,
    /// What applying as it goes did in earlier sessions to the table on
    /// screen, in this ECU.
    pub memory: crate::memory::Memory,
    /// Where those are kept: a folder in the settings folder.
    memory_folder: Option<PathBuf>,
    /// The Review grid shows what earlier sessions did.
    pub memory_shown: bool,
    /// The tuner pressed "Forget these" and is being asked once more.
    pub memory_forget_asked: bool,
    /// The ECU is being put back as it was.
    putting_back: bool,
    /// What the ECU holds now, when values have been sent to it that are
    /// not the open tune's own: staged here, not opened as the tune.
    ecu_holds: Option<Vec<u8>>,
    /// How many times the live connection had come back when last looked.
    came_back: u32,
    /// The axis points panel, while it is open.
    pub axis_edit: Option<AxisEdit>,
    /// The Review screen's channels, settings and result.
    pub review: crate::review::Review,
    /// Review the table against the live connection, not the opened log.
    pub review_live: bool,
    /// What the live connection has sent so far, as the Review screen reads
    /// it, and when it was last brought up to date.
    pub live_log: Option<crate::logs::LogView>,
    /// The Logs screen is on the live data, which grows as it arrives.
    pub logs_live: bool,
    /// The log that was open before the Logs screen turned to the live
    /// data, and where it came from, to go back to.
    log_parked: Option<(Option<crate::logs::LogView>, Option<PathBuf>)>,
    logs_live_at: Option<std::time::Instant>,
    /// The graphs to show on the live data once the first of it is in.
    logs_live_shown: Vec<usize>,
    live_log_at: Option<std::time::Instant>,
    pub io_view: IoView,
    /// The other tune on the Compare screen, and what differs from it.
    /// Copies kept of this tune each time it was saved, oldest first.
    pub saves: Vec<SavedVersion>,
    /// What the tuner wrote about the changes staged now. It goes with
    /// the copy kept when they are saved.
    pub save_note: String,
    /// The live connection to an ECU.
    pub live: crate::live::Live,
    /// The named choices of the selected single-value setting, if any.
    pub choices: Vec<String>,
    pub reference: Option<Loaded>,
    pub comparison: Option<crate::compare::Comparison>,
    /// The other tune's reading of the selected table.
    pub reference_table: Option<Table>,
    compared_for: Option<(Drafts, BTreeMap<String, String>)>,
    history: History,
    /// Changed input and output assignments, by function identity.
    pub io_drafts: BTreeMap<String, String>,
    review_picked: Option<String>,
    /// The table that was open when the knock review brought up the timing
    /// table, and the timing table it brought, so leaving the knock review
    /// can put the first one back.
    before_knock: Option<(TableId, TableId)>,
    /// The DBC that translates CAN logs. Remembered between runs.
    pub dbc: Option<PathBuf>,
    /// Name of a log being read in the background.
    pub loading: Option<String>,
    incoming: Option<std::sync::mpsc::Receiver<(PathBuf, Result<crate::logs::LogView, String>)>>,
    /// The folder remembered files are stored relative to, when inside it.
    base: Option<PathBuf>,
    favourites_file: Option<PathBuf>,
    dbc_file: Option<PathBuf>,
    /// The extra file last used for each `(ECU, input)`, such as a package.
    companions: BTreeMap<(String, String), PathBuf>,
    companions_file: Option<PathBuf>,
}

/// Playing the open log back on a table: the log's cursor is where the
/// engine is.
#[derive(Debug, Clone)]
pub struct Replay {
    /// Show the log's cursor on the table at all.
    pub shown: bool,
    pub playing: bool,
    /// Seconds of log played for each second on the clock.
    pub speed: f64,
    /// When the cursor was last moved on by playing.
    last: Option<std::time::Instant>,
    /// The log channels found for a table's two axes, and for what.
    found: Option<(String, [Option<usize>; 2])>,
    /// Where the log's cursor was when the table last followed it.
    followed: Option<f64>,
}

impl Replay {
    /// Start playing, or stop.
    pub fn toggle(&mut self) {
        self.playing = !self.playing;
        self.last = None;
    }

    /// Whether the log's cursor has moved since this was last asked. A
    /// table follows a cursor that moves, and is left alone to be
    /// scrolled while it stands still.
    pub fn moved(&mut self, cursor: Option<f64>) -> bool {
        std::mem::replace(&mut self.followed, cursor) != cursor
    }
}

impl Default for Replay {
    fn default() -> Self {
        Self {
            shown: true,
            playing: false,
            speed: 1.0,
            last: None,
            found: None,
            followed: None,
        }
    }
}

/// New points being typed for the selected table's axes.
#[derive(Debug, Clone, PartialEq)]
pub struct AxisEdit {
    pub table: TableId,
    /// The points across and down, as typed.
    pub points: [String; 2],
    /// What each axis can take, when its points can be changed at all.
    pub rooms: [Option<ecuworkbench_core::ecu::AxisRoom>; 2],
}

/// Where the engine is on a table, and where it has just been.
#[derive(Debug, Clone, PartialEq)]
pub struct Placed {
    pub point: crate::live::TablePoint,
    /// How many seconds ago, then the place across and down. Oldest first.
    pub trail: Vec<(f64, f64, f64)>,
    /// Read from the open log at its cursor, not from a live connection.
    pub replay: bool,
}

/// How often the tail behind a replayed point is read from the log.
const REPLAY_TAIL_EVERY: f64 = 0.1;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pace {
    Slow,
    Normal,
    Fast,
}

/// The Adjust menu. Steps count in the last digit the table shows: one for
/// slow, ten for normal, fifty for fast (one, five and twenty-five on whole numbers).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Adjust {
    Step {
        up: bool,
        pace: Pace,
    },
    Scale {
        multiply: f64,
        add: f64,
    },
    /// Blend from the four corners of the selection.
    Interpolate,
    /// Blend each row from its left end to its right end.
    InterpolateAcross,
    /// Blend each column from its top end to its bottom end.
    InterpolateDown,
    /// Pull each cell halfway toward the average of the cells beside it.
    Smooth,
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    let name = path.display();
    let length = std::fs::metadata(path)
        .map_err(|error| format!("Cannot read {name}: {error}"))?
        .len();
    if length > MAX_INPUT_BYTES {
        return Err(format!("{name} is larger than this app reads (256 MB)."));
    }
    std::fs::read(path).map_err(|error| format!("Cannot read {name}: {error}"))
}

/// Where a site is, in the table's own axis labels and units.
pub fn place(table: &Table, site: Site) -> String {
    table
        .axes
        .iter()
        .filter_map(|axis| {
            let index = usize::try_from(site[axis.role as usize]).ok()?;
            let label = axis.labels.get(index)?;
            (axis.labels.len() > 1).then(|| {
                if axis.unit.is_empty() || label.contains(&axis.unit) {
                    label.clone()
                } else {
                    format!("{label} {}", axis.unit)
                }
            })
        })
        .collect::<Vec<_>>()
        .join("  ·  ")
}

/// Write a new file. An existing file is never replaced.
fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .and_then(|mut file| file.write_all(bytes).and_then(|()| file.sync_all()))
}

/// A table's name with the tree path above it, such as `Engine.Efficiency.Value`.
/// One line of a spreadsheet file as its fields, with quotes undone.
fn csv_fields(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut characters = line.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '"' if quoted && characters.peek() == Some(&'"') => {
                current.push('"');
                characters.next();
            }
            '"' => quoted = !quoted,
            ',' | ';' | '\t' if !quoted => fields.push(std::mem::take(&mut current)),
            other => current.push(other),
        }
    }
    fields.push(current);
    fields
}

/// A remembered file as it is written down: relative when it is inside the
/// app's folder, in full otherwise.
fn stored(base: Option<&Path>, path: &Path) -> String {
    base.and_then(|base| path.strip_prefix(base).ok())
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

fn resolved(base: Option<&Path>, text: &str) -> PathBuf {
    let path = PathBuf::from(text);
    match base {
        Some(base) if path.is_relative() => base.join(path),
        _ => path,
    }
}

pub fn full_name(table: &TableSummary) -> String {
    table
        .group
        .iter()
        .map(String::as_str)
        .chain([table.name.as_str()])
        .collect::<Vec<_>>()
        .join(".")
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

impl App {
    pub fn new(config_directory: Option<PathBuf>) -> Self {
        let live_directory = config_directory.clone();
        let dbc_file = config_directory
            .as_ref()
            .map(|directory| directory.join("dbc.txt"));
        // Files inside the app's own folder are remembered relative to it,
        // so the folder can move to another drive or computer.
        let base = config_directory
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_owned);
        let dbc = dbc_file
            .as_deref()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| resolved(base.as_deref(), text.trim()))
            .filter(|path| path.is_file());
        let companions_file = config_directory
            .as_ref()
            .map(|directory| directory.join("companions.txt"));
        let companions = companions_file
            .as_deref()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| {
                text.lines()
                    .filter_map(|line| {
                        let mut parts = line.splitn(3, '\t');
                        Some((
                            (parts.next()?.to_owned(), parts.next()?.to_owned()),
                            resolved(base.as_deref(), parts.next()?),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let memory_folder = config_directory
            .as_ref()
            .map(|directory| directory.join("auto tune memory"));
        let layouts_file = config_directory
            .as_ref()
            .map(|directory| directory.join("layouts.txt"));
        let power_file = config_directory
            .as_ref()
            .map(|directory| directory.join("power.txt"));
        let favourites_file = config_directory.map(|directory| directory.join("favourites.txt"));
        let favourites = favourites_file
            .as_deref()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| {
                text.lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        Self {
            registry: AdapterRegistry::builtin(),
            mode: Mode::Setup,
            adapter_id: None,
            inputs: Vec::new(),
            loaded: None,
            selected: None,
            table: None,
            table_error: String::new(),
            cell: None,
            corner: None,
            editing: None,
            plane: 0,
            drafts: BTreeMap::new(),
            favourites,
            collapsed: BTreeSet::new(),
            query: String::new(),
            show_settings: true,
            details_open: false,
            table_view: crate::ui_surface::TableView::default(),
            surface_turn: crate::ui_surface::DEFAULT_TURN,
            message: String::new(),
            error: String::new(),
            scale: None,
            log: None,
            kept_run: None,
            log_path: None,
            layouts: layouts_file
                .as_deref()
                .map(crate::logtools::load_layouts)
                .unwrap_or_default(),
            layout_name: String::new(),
            layouts_file,
            power: power_file
                .as_deref()
                .and_then(crate::logtools::PowerSettings::load)
                .unwrap_or_default(),
            power_file,
            replay: Replay::default(),
            limits: Vec::new(),
            limits_for: None,
            limits_query: String::new(),
            limits_only_off: false,
            help_open: false,
            send_asked: false,
            keep_asked: None,
            put_back: None,
            sending: false,
            looking: false,
            auto: crate::auto::Auto::default(),
            memory: crate::memory::Memory::default(),
            memory_folder,
            memory_shown: false,
            memory_forget_asked: false,
            putting_back: false,
            ecu_holds: None,
            came_back: 0,
            axis_edit: None,
            review: crate::review::Review::default(),
            review_live: false,
            live_log: None,
            logs_live: false,
            log_parked: None,
            logs_live_at: None,
            logs_live_shown: Vec::new(),
            live_log_at: None,
            io_drafts: BTreeMap::new(),
            live: {
                let mut live = crate::live::Live::new(live_directory.as_deref());
                live.usual = crate::review::Role::usual_channels();
                live
            },
            saves: Vec::new(),
            save_note: String::new(),
            choices: Vec::new(),
            reference: None,
            comparison: None,
            reference_table: None,
            compared_for: None,
            history: History::default(),
            io_view: IoView {
                assigned_only: true,
                pins_only: true,
                ..IoView::default()
            },
            review_picked: None,
            before_knock: None,
            dbc,
            loading: None,
            incoming: None,
            base,
            favourites_file,
            dbc_file,
            companions,
            companions_file,
        }
    }

    /// The log channel a table's axis reads from: the one the ECU's files
    /// name, else the one named like the axis, in the same unit.
    fn log_channel(
        log: &crate::logs::LogView,
        axis: &ecuworkbench_core::ecu::Axis,
    ) -> Option<usize> {
        let named = axis
            .channel
            .as_ref()
            .and_then(|named| log.channels.iter().position(|c| c.name == *named));
        let found = named.or_else(|| {
            let words: Vec<String> = axis
                .name
                .to_lowercase()
                .split(|character: char| !character.is_alphanumeric())
                .filter(|word| !word.is_empty())
                .map(str::to_owned)
                .collect();
            let wanted: Vec<&str> = words.iter().map(String::as_str).collect();
            // A one-letter name is a placeholder, not a channel's name.
            (wanted.iter().any(|word| word.len() > 1))
                .then(|| log.find(&wanted))
                .flatten()
        })?;
        let plain = |unit: &str| unit.to_lowercase().replace(' ', "");
        let (mine, theirs) = (plain(&axis.unit), plain(&log.channels[found].unit));
        (mine.is_empty() || theirs.is_empty() || mine == theirs).then_some(found)
    }

    /// The open log's channels for a table's across and down axes, for
    /// playing the log back on it. Nothing while connected to an ECU.
    pub fn replay_channels(&mut self, table: &Table) -> [Option<usize>; 2] {
        if self.live.status() == crate::live::Status::Connected {
            return [None, None];
        }
        let Some(log) = &self.log else {
            return [None, None];
        };
        let key = format!("{} {} {}", table.summary.id, log.name, log.channels.len());
        if let Some((known, found)) = &self.replay.found
            && *known == key
        {
            return *found;
        }
        let found = [AxisRole::X, AxisRole::Y].map(|role| {
            let axis = table.axes.iter().find(|axis| axis.role == role)?;
            Self::log_channel(log, axis)
        });
        self.replay.found = Some((key, found));
        found
    }

    /// Move the log's cursor on while it is playing. Returns true while
    /// there is more to play, so the screen keeps drawing.
    pub fn advance_replay(&mut self) -> bool {
        let now = std::time::Instant::now();
        let last = self.replay.last.replace(now);
        let Some(log) = self.log.as_mut().filter(|_| self.replay.playing) else {
            self.replay.playing = false;
            self.replay.last = None;
            return false;
        };
        let passed = last.map_or(0.0, |last| (now - last).as_secs_f64().min(0.25));
        let next = log.cursor.unwrap_or(log.view.0) + passed * self.replay.speed;
        if next >= log.duration {
            log.cursor = Some(log.duration);
            self.replay.playing = false;
            self.replay.last = None;
            return false;
        }
        log.cursor = Some(next);
        // Keep the cursor on screen on the Logs screen too.
        if next > log.view.1 {
            log.pan(next - log.view.1 + (log.view.1 - log.view.0) * 0.5);
        }
        true
    }

    /// Where the engine is on this table: from the live connection while
    /// there is one, else from the open log at its cursor.
    pub fn table_point(&mut self, table: &Table) -> Option<Placed> {
        if let Some(point) = self.live.table_point(table) {
            let now = self.live.clock();
            let trail = self
                .live
                .trail
                .iter()
                .map(|(at, x, y)| (now - at, *x, *y))
                .collect();
            return Some(Placed {
                point,
                trail,
                replay: false,
            });
        }
        if !self.replay.shown {
            return None;
        }
        let found = self.replay_channels(table);
        let log = self.log.as_mut()?;
        let now = log.cursor?;
        for index in found.into_iter().flatten() {
            log.ensure(index);
        }
        let axis = |role| table.axes.iter().find(|axis| axis.role == role);
        let read = |channel: Option<usize>, role, seconds: f64| {
            let value = log.trace_of(channel?)?.value_at(seconds)?;
            let place = crate::live::place_on_axis(&axis(role)?.labels, f64::from(value))?;
            Some((value, place))
        };
        let point = crate::live::TablePoint {
            x: read(found[0], AxisRole::X, now),
            y: read(found[1], AxisRole::Y, now),
        };
        if point.x.is_none() && point.y.is_none() {
            return None;
        }
        // Where it had been over the seconds before, read from the log.
        let steps = (crate::live::TAIL_SECONDS / REPLAY_TAIL_EVERY) as usize;
        let mut trail: Vec<(f64, f64, f64)> = Vec::new();
        for step in (0..=steps).rev() {
            let ago = step as f64 * REPLAY_TAIL_EVERY;
            let (Some((_, x)), Some((_, y))) = (
                read(found[0], AxisRole::X, now - ago),
                read(found[1], AxisRole::Y, now - ago),
            ) else {
                continue;
            };
            let moved = trail
                .last()
                .is_none_or(|(_, was_x, was_y)| (was_x - x).abs() + (was_y - y).abs() > 0.01);
            if moved {
                trail.push((ago, x, y));
            }
        }
        Some(Placed {
            point,
            trail,
            replay: true,
        })
    }

    /// Work out the tune's warnings and limits again when the tune or its
    /// staged changes have changed. Staged values are the ones shown.
    pub fn refresh_limits(&mut self) {
        let Some(loaded) = &self.loaded else {
            self.limits.clear();
            self.limits_for = None;
            return;
        };
        let key = (
            format!("{} {}", loaded.tune_name, loaded.identity.source_sha256),
            self.drafts.clone(),
        );
        if self.limits_for.as_ref() == Some(&key) {
            return;
        }
        let drafts = &self.drafts;
        self.limits = crate::limits::find(&loaded.tables, &|summary| {
            let mut table = loaded.document.table(&summary.id).ok()?;
            if let Some(staged) = drafts.get(&summary.id) {
                for cell in &mut table.cells {
                    if let Some(text) = staged.get(&cell.site) {
                        cell.text = text.clone();
                    }
                }
            }
            Some(crate::limits::table_words(&table))
        });
        self.limits_for = Some(key);
    }

    /// What the selected table's across and down axes can take, when the
    /// ECU's plugin can write new points to them.
    pub fn axis_rooms(&self) -> [Option<ecuworkbench_core::ecu::AxisRoom>; 2] {
        let (Some(loaded), Some(id)) = (&self.loaded, &self.selected) else {
            return [None, None];
        };
        [AxisRole::X, AxisRole::Y].map(|role| loaded.document.axis_room(id, role))
    }

    /// Open the axis points panel for the selected table, filled in with
    /// the points it has now. Or close it.
    pub fn toggle_axis_edit(&mut self) {
        if self.axis_edit.take().is_some() {
            return;
        }
        let (Some(table), Some(id)) = (&self.table, &self.selected) else {
            return;
        };
        let rooms = self.axis_rooms();
        let points = [AxisRole::X, AxisRole::Y].map(|role| {
            table
                .axes
                .iter()
                .find(|axis| axis.role == role)
                .map(|axis| axis.labels.join("  "))
                .unwrap_or_default()
        });
        self.axis_edit = Some(AxisEdit {
            table: id.clone(),
            points,
            rooms,
        });
    }

    /// The selected table with the typed axis points: which axes change,
    /// and every value worked out again for the new points. Staged values
    /// are the ones re-worked.
    pub fn reshape(&self) -> Result<ecuworkbench_core::ecu::Reshape, String> {
        let (Some(table), Some(edit)) = (&self.table, &self.axis_edit) else {
            return Err("Open a table's axis points first.".to_owned());
        };
        if self.selected.as_ref() != Some(&edit.table) {
            return Err("These points were typed for another table.".to_owned());
        }
        let shape = table.shape();
        // Each axis as it is now, and as typed where it can change.
        let mut old: [Vec<f64>; 2] = [Vec::new(), Vec::new()];
        let mut new: [Vec<f64>; 2] = [Vec::new(), Vec::new()];
        let mut axes: [Option<Vec<String>>; 3] = [None, None, None];
        for (index, role) in [AxisRole::X, AxisRole::Y].into_iter().enumerate() {
            let way = ["across", "down"][index];
            let labels = table
                .axes
                .iter()
                .find(|axis| axis.role == role)
                .map(|axis| axis.labels.clone());
            let now: Option<Vec<f64>> = labels.as_ref().and_then(|labels| {
                labels
                    .iter()
                    .map(|label| label.trim().parse::<f64>().ok())
                    .collect()
            });
            // An axis that cannot change, or is not numbers, stays put: its
            // places stand for themselves.
            let places: Vec<f64> = (0..shape[index]).map(|place| place as f64).collect();
            let (Some(room), Some(now)) = (&edit.rooms[index], now) else {
                old[index] = places.clone();
                new[index] = places;
                continue;
            };
            let typed = crate::rework::points(&edit.points[index])
                .map_err(|problem| format!("The points {way}: {problem}"))?;
            if room.fewest == room.capacity && typed.len() != room.capacity {
                return Err(format!(
                    "This table always has {} points {way}: they can be moved, but none added or taken away. {} were typed.",
                    room.capacity,
                    typed.len()
                ));
            }
            if typed.len() < room.fewest {
                return Err(format!(
                    "The table needs {} points {way} at least, and {} were typed.",
                    room.fewest,
                    typed.len()
                ));
            }
            if typed.len() > room.capacity {
                return Err(format!(
                    "The table holds {} points {way} at most, and {} were typed.",
                    room.capacity,
                    typed.len()
                ));
            }
            let outside = typed.iter().find(|point| {
                room.minimum.is_some_and(|low| **point < low)
                    || room.maximum.is_some_and(|high| **point > high)
            });
            if let Some(point) = outside {
                return Err(format!(
                    "{point} is outside what the axis {way} can hold ({} to {}).",
                    room.minimum.map_or("any".to_owned(), |low| low.to_string()),
                    room.maximum
                        .map_or("any".to_owned(), |high| high.to_string()),
                ));
            }
            if typed != now {
                axes[index] = Some(typed.iter().map(f64::to_string).collect());
            }
            old[index] = now;
            new[index] = typed;
        }
        if axes.iter().all(Option::is_none) {
            return Err("The points are the same as the table has now.".to_owned());
        }
        // As many decimal places as the table shows.
        let decimals = table
            .cells
            .iter()
            .filter_map(|cell| cell.text.split_once('.').map(|(_, part)| part.trim().len()))
            .max()
            .unwrap_or(0)
            .min(6);
        let mut body = BTreeMap::new();
        for plane in 0..shape[2] as u64 {
            let mut rows = Vec::with_capacity(shape[1]);
            for y in 0..shape[1] as u64 {
                let mut row = Vec::with_capacity(shape[0]);
                for x in 0..shape[0] as u64 {
                    let site = [x, y, plane];
                    let text = self
                        .drafts
                        .get(&edit.table)
                        .and_then(|staged| staged.get(&site))
                        .cloned()
                        .or_else(|| table.cell(site).map(|cell| cell.text.clone()));
                    let value = text
                        .and_then(|text| text.trim().parse::<f64>().ok())
                        .ok_or("This table has values that are not numbers, so it cannot be re-worked.")?;
                    row.push(value);
                }
                rows.push(row);
            }
            let reworked = crate::rework::rework(&old[0], &old[1], &rows, &new[0], &new[1]);
            for (y, row) in reworked.iter().enumerate() {
                for (x, value) in row.iter().enumerate() {
                    let mut text = format!("{value:.decimals$}");
                    if text
                        .trim_start_matches('-')
                        .chars()
                        .all(|c| c == '0' || c == '.')
                    {
                        text = text.trim_start_matches('-').to_owned();
                    }
                    body.insert([x as u64, y as u64, plane], text);
                }
            }
        }
        Ok(ecuworkbench_core::ecu::Reshape {
            table: edit.table.clone(),
            axes,
            body,
        })
    }

    /// Save the tune with the selected table on its new axis points, as a
    /// new file, and open that file to carry on from. Changes staged in
    /// other tables go into the file too.
    pub fn save_reshaped(&mut self, path: &Path) {
        self.error.clear();
        self.message.clear();
        let reshape = match self.reshape() {
            Ok(reshape) => reshape,
            Err(problem) => {
                self.error = problem;
                return;
            }
        };
        let Some(loaded) = &self.loaded else {
            return;
        };
        let Some((format, _, _)) = self.export_format() else {
            self.error = "This ECU has no export.".into();
            return;
        };
        if self.inputs.iter().any(|input| input.path == path) {
            self.error = "Choose a new file name. The original files are never changed.".into();
            return;
        }
        let drafts: Vec<_> = self
            .drafts
            .iter()
            .map(|(table, changes)| TableDraft {
                table: table.clone(),
                changes: changes.clone(),
            })
            .collect();
        let output = match loaded.document.export_reshaped(format, &drafts, &reshape) {
            Ok(output) => output,
            Err(error) => {
                self.error = error.message;
                return;
            }
        };
        if let Err(error) = write_new(path, &output.bytes) {
            self.error = format!("Could not save {}: {error}", path.display());
            return;
        }
        self.keep_version(path, &output.bytes, output.changed_cells);
        // Carry on from the new file: the table is a different size now.
        let extra: Vec<ChosenInput> = self
            .inputs
            .iter()
            .filter(|input| input.key != "tune")
            .map(|input| ChosenInput {
                key: input.key,
                path: input.path.clone(),
            })
            .collect();
        let table = reshape.table.clone();
        self.axis_edit = None;
        self.open_tune(path.to_owned(), extra);
        if self.error.is_empty() {
            self.select_table(table);
            self.message = format!(
                "Saved {} with the new axis points and opened it. Check the table before going on.",
                file_name(path)
            );
        }
    }

    /// Gather what a session report says: the tune and its staged
    /// changes, the open log's health check and pulls, what the Review
    /// screen last worked out for the selected table, and the warnings.
    pub fn session_report(&mut self) -> crate::report::Report {
        use crate::report::{Changed, LogPart, Report, ReviewPart};
        self.refresh_limits();
        // The stamp used for file names, with its time written as a time.
        let mut when = crate::watch::timestamp();
        if when.len() >= 2 && when.is_char_boundary(when.len() - 2) {
            when.insert(when.len() - 2, ':');
        }
        let mut report = Report {
            when,
            ..Report::default()
        };
        if let Some(loaded) = &self.loaded {
            report.tune = Some((
                loaded.tune_name.clone(),
                format!("{} {}", loaded.identity.brand, loaded.identity.profile),
            ));
            for (id, staged) in &self.drafts {
                let Ok(table) = loaded.document.table(id) else {
                    continue;
                };
                // Where a cell is, by what its axes read there.
                let place = |site: &Site| -> String {
                    table
                        .axes
                        .iter()
                        .filter(|axis| axis.labels.len() > 1)
                        .filter_map(|axis| {
                            let label = axis.labels.get(site[axis.role as usize] as usize)?;
                            Some(format!("{label} {}", axis.unit).trim().to_owned())
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                let cells: Vec<(String, String, String)> = staged
                    .iter()
                    .filter_map(|(site, now)| {
                        let was = table.cell(*site)?.text.clone();
                        (was != *now).then(|| (place(site), was, now.clone()))
                    })
                    .collect();
                if !cells.is_empty() {
                    report.changes.push(Changed {
                        name: loaded
                            .tables
                            .iter()
                            .find(|summary| summary.id == *id)
                            .map_or_else(|| id.as_str().to_owned(), full_name),
                        unit: table.summary.unit.clone(),
                        cells,
                    });
                }
            }
        }
        report.note = self.save_note.trim().to_owned();
        report.versions = self
            .saves
            .iter()
            .rev()
            .map(|saved| {
                (
                    saved.when.clone(),
                    saved.cells,
                    saved.changed.join("; "),
                    saved.note.clone(),
                )
            })
            .collect();
        report.warnings = self
            .limits
            .iter()
            .filter(|group| group.warning)
            .map(|group| {
                // As on the Limits screen: a long group leaves out what is off.
                let fold = group.lines.len() > 10;
                let settings: Vec<String> = group
                    .lines
                    .iter()
                    .filter(|line| !(fold && line.is_off()))
                    .map(|line| format!("{} {}", line.label, line.value).trim().to_owned())
                    .collect();
                (group.title.clone(), group.state, settings.join("; "))
            })
            .collect();
        if let Some(log) = self.log.as_mut() {
            let health = crate::health::check(log)
                .into_iter()
                .map(|line| (line.level, line.title, line.detail))
                .collect();
            let pulls = crate::logtools::find_pulls(log)
                .unwrap_or_default()
                .iter()
                .map(|pull| (crate::logs::clock(pull.from, false), pull.words()))
                .collect();
            report.log = Some(LogPart {
                name: log.name.clone(),
                length: crate::logs::clock(log.duration, false),
                health,
                pulls,
            });
        }
        // The fuel review, when it was last worked out for this table.
        let review = &self.review;
        if let Some(table) = &self.table
            && review.table_id() == Some(table.summary.id.as_str())
            && review.outcome.total > 0
            && !review.knock.on
            && !review.map.on
        {
            let changes: Vec<crate::review::Suggestion> = review
                .values(table, self.plane, &|_| true)
                .iter()
                .filter_map(|(site, _)| review.suggestion(table, *site))
                .collect();
            let by_amount = |a: &&crate::review::Suggestion, b: &&crate::review::Suggestion| {
                a.amount.total_cmp(&b.amount)
            };
            let against = if self.review_live {
                "the live connection".to_owned()
            } else {
                self.log
                    .as_ref()
                    .map(|log| log.name.clone())
                    .unwrap_or_default()
            };
            report.review = Some(ReviewPart {
                table: full_name(&table.summary),
                against,
                used: review.outcome.used,
                total: review.outcome.total,
                would_change: changes.len(),
                range: changes
                    .iter()
                    .min_by(by_amount)
                    .zip(changes.iter().max_by(by_amount))
                    .map(|(low, high)| (low.label(), high.label())),
                covered: (review.covered().0, table.shape()[0] * table.shape()[1]),
                rough: review.rough(table, self.plane).len(),
                left_out: review
                    .outcome
                    .skipped
                    .iter()
                    .map(|(why, count)| ((*why).to_owned(), *count))
                    .collect(),
            });
        }
        report
    }

    /// Write the session report as a web page.
    pub fn save_report(&mut self, path: &Path) {
        let page = crate::report::html(&self.session_report());
        match std::fs::write(path, page) {
            Ok(()) => {
                self.message = format!(
                    "Saved the session report to {}. Open it in a web browser.",
                    file_name(path)
                );
            }
            Err(error) => self.error = format!("Could not save {}: {error}", path.display()),
        }
    }

    /// Remember what the open log is showing as a named layout, in place
    /// of any layout already called that.
    pub fn save_layout(&mut self) {
        let name = self.layout_name.trim().to_owned();
        let Some(log) = &self.log else {
            return;
        };
        if name.is_empty() {
            self.error = "Give the layout a name first.".to_owned();
            return;
        }
        if log.shown.is_empty() {
            self.error = "No graphs are shown, so there is nothing to save.".to_owned();
            return;
        }
        let layout = crate::logtools::Layout::of(log, &name);
        let count = layout.channels.len();
        match self.layouts.iter_mut().find(|known| known.name == name) {
            Some(known) => *known = layout,
            None => self.layouts.push(layout),
        }
        self.store_layouts();
        if self.error.is_empty() {
            self.message = format!("Saved the layout \"{name}\" with {count} graphs.");
            self.layout_name.clear();
        }
    }

    /// Show a saved layout's graphs in the open log.
    pub fn apply_layout(&mut self, index: usize) {
        let (Some(layout), Some(log)) = (self.layouts.get(index), self.log.as_mut()) else {
            return;
        };
        let missing = layout.apply(log);
        self.message = if missing.is_empty() {
            format!("Showing the layout \"{}\".", layout.name)
        } else {
            format!(
                "Showing the layout \"{}\". This log does not have: {}.",
                layout.name,
                missing.join(", ")
            )
        };
    }

    pub fn delete_layout(&mut self, index: usize) {
        if index < self.layouts.len() {
            let gone = self.layouts.remove(index);
            self.store_layouts();
            self.message = format!("Deleted the layout \"{}\".", gone.name);
        }
    }

    fn store_layouts(&mut self) {
        if let Some(file) = &self.layouts_file
            && let Err(error) = crate::logtools::save_layouts(file, &self.layouts)
        {
            self.error = format!("Could not save the layouts: {error}");
        }
    }

    /// Add the power estimate to the open log, and remember the car.
    pub fn estimate_power(&mut self) {
        let Some(log) = self.log.as_mut() else {
            return;
        };
        match crate::logtools::add_power_estimate(log, &self.power) {
            Ok((power, torque)) => {
                for index in [power, torque] {
                    if !log.is_shown(index) {
                        log.toggle(index);
                    }
                }
                self.message = "Added Estimated Wheel Power and Estimated Torque to this log. They are rough: good for comparing pulls, not for a number to quote.".to_owned();
                if let Some(file) = &self.power_file
                    && let Err(error) = self.power.save(file)
                {
                    self.error = format!("Could not save the car's details: {error}");
                }
            }
            Err(problem) => self.error = problem,
        }
    }

    /// Save the time shown, for the graphed channels, as a spreadsheet.
    pub fn save_stretch(&mut self, path: &Path) {
        let Some(log) = self.log.as_mut() else {
            return;
        };
        let channels = log.shown.clone();
        let (text, rows) = crate::logtools::stretch_csv(log, &channels, log.view);
        match std::fs::write(path, text) {
            Ok(()) => {
                self.message = format!(
                    "Saved {rows} rows of {} channels to {}.",
                    channels.len(),
                    file_name(path)
                );
            }
            Err(error) => self.error = format!("Could not save {}: {error}", path.display()),
        }
    }

    /// The open tune's reader for this file, when the file is a kind of
    /// recording its plugin translates.
    fn recording_reader(&self, path: &Path) -> Option<ecuworkbench_core::ecu::ReadRecording> {
        let reader = self.loaded.as_ref()?.document.recording_reader()?;
        let name = file_name(path).to_lowercase();
        reader
            .endings
            .iter()
            .any(|ending| name.ends_with(&format!(".{ending}")))
            .then_some(reader.read)
    }

    fn read_log(
        path: &Path,
        dbc: Option<&Path>,
        recording: Option<ecuworkbench_core::ecu::ReadRecording>,
    ) -> Result<crate::logs::LogView, String> {
        if let Some(read) = recording {
            return crate::logs::LogView::open_recording(path, &read);
        }
        if crate::logs::is_network_recording(path) {
            return Err(crate::logs::NEEDS_ITS_TUNE.into());
        }
        if crate::logs::is_capture(path) {
            return crate::logs::LogView::open_capture(path);
        }
        if crate::logs::is_haltech_log(path) {
            return crate::logs::LogView::open_haltech(path);
        }
        if crate::logs::is_mlg(path) {
            return crate::logs::LogView::open_mlg(path);
        }
        if crate::logs::is_locked_haltech_log(path) {
            return Err(crate::logs::LOCKED_HALTECH_LOG.into());
        }
        if !crate::logs::is_can_log(path) {
            // A text log may be Haltech's or MoTeC's: its first line says.
            if let Ok(bytes) = std::fs::read(path)
                && crate::haltech_csv::is_haltech_csv(&bytes)
            {
                return crate::logs::LogView::from_haltech_csv(
                    &bytes,
                    crate::logs::file_name(path),
                );
            }
            return crate::logs::LogView::open(path);
        }
        match dbc {
            Some(dbc) => crate::logs::LogView::open_can(path, dbc),
            None => Err("A CAN log needs a DBC file to translate it. Choose one first.".into()),
        }
    }

    fn accept_log(&mut self, path: PathBuf, result: Result<crate::logs::LogView, String>) {
        match result {
            Ok(log) => {
                self.message = format!("Loaded {}. {}", log.name, log.note)
                    .trim_end()
                    .to_owned();
                let mut log = log;
                if let Some(warning) = log.warning.clone() {
                    self.error = warning;
                }
                log.add_calculated(&self.live.calculated);
                if let Some(spread) = log.exhaust_spread() {
                    log.add_calculated(&[spread]);
                }
                // A log opened by hand takes the Logs screen from the live
                // data; there is nothing put aside to go back to.
                self.logs_live = false;
                self.log_parked = None;
                self.log = Some(log);
                self.log_path = Some(path);
                self.mode = Mode::Logs;
            }
            Err(error) => self.error = error,
        }
    }

    /// Open a log and wait for it. A failed open keeps the current log.
    pub fn open_log(&mut self, path: &Path) {
        self.error.clear();
        let result = Self::read_log(path, self.dbc.as_deref(), self.recording_reader(path));
        self.accept_log(path.to_owned(), result);
    }

    /// Open a log without holding up the window. Call [`Self::poll`] each frame.
    pub fn start_log(&mut self, path: &Path) {
        self.error.clear();
        let (sender, receiver) = std::sync::mpsc::channel();
        let recording = self.recording_reader(path);
        let (path, dbc) = (path.to_owned(), self.dbc.clone());
        self.loading = Some(file_name(&path));
        self.incoming = Some(receiver);
        self.mode = Mode::Logs;
        std::thread::spawn(move || {
            let result = Self::read_log(&path, dbc.as_deref(), recording);
            let _ = sender.send((path, result));
        });
    }

    /// Make a `.unilog` beside each MoTeC `.ld` log without holding up the
    /// window, then open the last one made. Call [`Self::poll`] each frame.
    pub fn start_ld_to_unilog(&mut self, paths: Vec<PathBuf>) {
        let Some(last) = paths.last() else {
            return;
        };
        self.error.clear();
        let (sender, receiver) = std::sync::mpsc::channel();
        self.loading = Some(file_name(last));
        self.incoming = Some(receiver);
        self.mode = Mode::Logs;
        std::thread::spawn(move || {
            let _ = sender.send(crate::logs::LogView::from_ld_files(&paths));
        });
    }

    /// Mark every moment in the open log where one of the alarms would
    /// have tripped.
    pub fn check_log_alarms(&mut self) {
        self.error.clear();
        let alarms = self.live.alarms();
        let Some(log) = &mut self.log else {
            return;
        };
        let (found, missing) = log.check_alarms(&alarms);
        self.message = match found {
            0 => "No alarm would have tripped in this log.".to_owned(),
            1 => "1 alarm moment marked. Use Next marker to go to it.".to_owned(),
            count => format!("{count} alarm moments marked. Use Next marker to step through them."),
        };
        if !missing.is_empty() {
            self.error = format!(
                "Not checked, because this log has no channel by that name: {}.",
                missing.join("; ")
            );
        }
    }

    /// Take a log that finished reading in the background.
    pub fn poll(&mut self) {
        let Some(receiver) = &self.incoming else {
            return;
        };
        match receiver.try_recv() {
            Ok((path, result)) => {
                self.incoming = None;
                self.loading = None;
                self.accept_log(path, result);
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.incoming = None;
                self.loading = None;
                self.error = "Reading the log stopped unexpectedly.".into();
            }
        }
    }

    /// Choose the DBC for CAN logs, and remember it.
    pub fn set_dbc(&mut self, path: PathBuf) {
        if let Some(file) = &self.dbc_file {
            let _ = file
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(file, stored(self.base.as_deref(), &path)));
        }
        self.dbc = Some(path);
    }

    pub fn adapters(&self) -> Vec<AdapterDescriptor> {
        self.registry
            .adapters()
            .map(|adapter| adapter.descriptor())
            .collect()
    }

    pub fn slots(&self) -> Vec<InputSlot> {
        self.adapter_id
            .and_then(|id| self.registry.find(id))
            .map(|adapter| adapter.inputs())
            .unwrap_or_default()
    }

    pub fn choose_adapter(&mut self, id: &'static str) {
        if self.adapter_id != Some(id) {
            self.adapter_id = Some(id);
            self.inputs.clear();
        }
    }

    pub fn input(&self, key: &str) -> Option<&Path> {
        self.inputs
            .iter()
            .find(|input| input.key == key)
            .map(|input| input.path.as_path())
    }

    /// Set one input. When no ECU is chosen yet, the file picks it: an exact
    /// match by one plugin selects that plugin; anything else is left to the
    /// user rather than guessed.
    pub fn set_input(&mut self, key: &'static str, path: PathBuf) {
        self.error.clear();
        if self.adapter_id.is_none() {
            match self.detect(&path) {
                Ok(Some(id)) => self.adapter_id = Some(id),
                Ok(None) => {
                    self.error = "Choose the ECU first. This file does not identify one.".into();
                    return;
                }
                Err(error) => {
                    self.error = error;
                    return;
                }
            }
        }
        self.inputs.retain(|input| input.key != key);
        self.inputs.push(ChosenInput { key, path });
    }

    fn detect(&self, path: &Path) -> Result<Option<&'static str>, String> {
        let bytes = read(path)?;
        let head = &bytes[..bytes.len().min(DETECT_BYTES)];
        let found = self.registry.detect(&file_name(path), head);
        let strongest = found.first().map(|(_, detection)| *detection);
        let mut best = found
            .iter()
            .filter(|(_, detection)| Some(*detection) == strongest);
        Ok(match (best.next(), best.next()) {
            (Some((adapter, _)), None) => Some(adapter.descriptor().id),
            _ => None,
        })
    }

    /// Open a tune from a path, letting the file choose the ECU. Extra files
    /// the ECU wants, such as a MoTeC package, are found without asking when
    /// that is unambiguous.
    pub fn open_tune(&mut self, tune: PathBuf, extra: Vec<ChosenInput>) {
        // What was kept for putting an ECU back belongs to the tune that
        // was open.
        self.put_back = None;
        self.send_asked = false;
        self.keep_asked = None;
        self.auto.forget();
        self.memory.end();
        self.ecu_holds = None;
        self.review.settings.since.clear();
        self.adapter_id = None;
        self.inputs.clear();
        self.set_input("tune", tune);
        if self.error.is_empty() {
            for input in extra {
                self.inputs.retain(|existing| existing.key != input.key);
                self.inputs.push(input);
            }
            let found = self.find_companions();
            self.load();
            if self.error.is_empty() && !found.is_empty() {
                self.message = format!("{} Also using {}.", self.message, found.join(" and "));
            }
        }
    }

    /// Fill inputs the user did not choose: the file used last time for this
    /// ECU, else the only file of the right kind beside the tune. A file is
    /// kept only if the tune opens with it. Returns what was found, in words.
    fn find_companions(&mut self) -> Vec<String> {
        let (Some(adapter), Some(tune)) = (self.adapter_id, self.input("tune").map(Path::to_owned))
        else {
            return Vec::new();
        };
        // Beside the tune, and in a TunerStudio project's own settings folder.
        let folders = tune
            .parent()
            .map(|folder| vec![folder.to_owned(), folder.join("projectCfg")])
            .unwrap_or_default();
        let beside: Vec<PathBuf> = folders
            .iter()
            .filter_map(|folder| std::fs::read_dir(folder).ok())
            .flatten()
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| path.is_file() && *path != tune)
            .collect();
        let mut found = Vec::new();
        for slot in self.slots() {
            // What was read from an ECU is only ever opened on purpose.
            if slot.key == "tune"
                || slot.key == ecuworkbench_core::ecu::FROM_ECU_INPUT
                || self.input(slot.key).is_some()
            {
                continue;
            }
            let mut candidates: Vec<(PathBuf, &str)> = Vec::new();
            for extension in slot.extensions {
                let ending = format!(".{extension}");
                let matching: Vec<&PathBuf> = beside
                    .iter()
                    .filter(|path| file_name(path).to_lowercase().ends_with(&ending))
                    .collect();
                // One file of the kind, or the one TunerStudio names for it.
                let chosen = match matching.as_slice() {
                    [only] => Some(*only),
                    several => several
                        .iter()
                        .copied()
                        .find(|path| file_name(path).eq_ignore_ascii_case("mainController.ini")),
                };
                if let Some(chosen) = chosen {
                    candidates.push((chosen.clone(), "found beside the tune"));
                }
            }
            if let Some(last) = self
                .companions
                .get(&(adapter.to_owned(), slot.key.to_owned()))
                .filter(|path| path.is_file())
            {
                candidates.push((last.clone(), "used last time"));
            }
            for (path, how) in candidates {
                let name = file_name(&path);
                self.inputs.push(ChosenInput {
                    key: slot.key,
                    path,
                });
                if self.load_candidate().is_ok() {
                    found.push(format!("{} {name} ({how})", slot.label.to_lowercase()));
                    break;
                }
                self.inputs.pop();
            }
        }
        found
    }

    fn remember_companions(&mut self) {
        let Some(adapter) = self.adapter_id else {
            return;
        };
        for input in &self.inputs {
            if input.key != "tune" && input.key != ecuworkbench_core::ecu::FROM_ECU_INPUT {
                self.companions.insert(
                    (adapter.to_owned(), input.key.to_owned()),
                    input.path.clone(),
                );
            }
        }
        if let Some(file) = &self.companions_file {
            let text: String = self
                .companions
                .iter()
                .map(|((adapter, key), path)| {
                    format!("{adapter}\t{key}\t{}\n", stored(self.base.as_deref(), path))
                })
                .collect();
            let _ = file
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(file, text));
        }
    }

    /// Load the chosen inputs. A failed load keeps the current session.
    pub fn load(&mut self) {
        self.error.clear();
        self.message.clear();
        match self.load_candidate() {
            Ok(loaded) => {
                self.message = format!("Loaded {}.", loaded.tune_name);
                self.selected = self
                    .favourites
                    .iter()
                    .find_map(|id| loaded.tables.iter().find(|table| table.id.as_str() == id))
                    .or_else(|| loaded.tables.iter().find(|table| table.edit.is_editable()))
                    .or_else(|| loaded.tables.first())
                    .map(|table| table.id.clone());
                // Start with only the selected table's group open.
                let open = self
                    .selected
                    .as_ref()
                    .and_then(|id| loaded.tables.iter().find(|table| &table.id == id))
                    .and_then(|table| table.group.first().cloned());
                self.collapsed = loaded
                    .tables
                    .iter()
                    .filter_map(|table| table.group.first().cloned())
                    .filter(|group| Some(group) != open.as_ref())
                    .collect();
                self.loaded = Some(loaded);
                self.drafts.clear();
                self.reference = None;
                self.comparison = None;
                self.reference_table = None;
                self.history = History::default();
                self.saves = self
                    .saves_folder()
                    .map(|folder| read_saves(&folder))
                    .unwrap_or_default();
                self.io_drafts.clear();
                self.io_view.selected = None;
                self.io_view.pin = None;
                self.io_view.choices_for = None;
                self.remember_companions();
                self.mode = Mode::Tune;
                self.refresh_table();
            }
            Err(error) => self.error = error,
        }
    }

    fn load_candidate(&self) -> Result<Loaded, String> {
        self.load_inputs(&self.inputs)
    }

    fn load_inputs(&self, inputs: &[ChosenInput]) -> Result<Loaded, String> {
        let id = self.adapter_id.ok_or("Choose the ECU first.")?;
        let adapter = self.registry.find(id).ok_or("That ECU is not available.")?;
        let mut files = Vec::new();
        for input in inputs {
            files.push((input.key, file_name(&input.path), read(&input.path)?));
        }
        let sources: Vec<_> = files
            .iter()
            .map(|(key, name, bytes)| SourceBytes {
                key,
                file_name: name,
                bytes,
            })
            .collect();
        let document: std::sync::Arc<dyn TuneDocument> =
            std::sync::Arc::from(adapter.open(&sources).map_err(|error| error.message)?);
        Ok(Loaded {
            adapter: adapter.descriptor(),
            identity: document.identity(),
            capabilities: document.capabilities(),
            tables: document.tables(),
            io: document.io(),
            tune_name: inputs
                .iter()
                .find(|input| input.key == "tune")
                .map(|input| file_name(&input.path))
                .unwrap_or_default(),
            document,
        })
    }

    /// Open another tune for the same ECU to compare with. The extra files
    /// it needs are taken from the open tune, else from beside it.
    pub fn open_reference(&mut self, path: &Path) {
        self.error.clear();
        if self.loaded.is_none() {
            self.error = "Open your tune first, then choose the one to compare it with.".into();
            return;
        }
        match self.detect(path) {
            Ok(Some(id)) if Some(id) != self.adapter_id => {
                self.error = "The other tune is for a different ECU.".into();
                return;
            }
            Err(error) => {
                self.error = error;
                return;
            }
            _ => {}
        }
        let tune = ChosenInput {
            key: "tune",
            path: path.to_owned(),
        };
        let beside: Vec<PathBuf> = path
            .parent()
            .and_then(|folder| std::fs::read_dir(folder).ok())
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|other| other.is_file() && other != path)
            .collect();
        let mut inputs = vec![tune];
        let mut last_error = None;
        for slot in self.slots() {
            if slot.key == "tune" {
                continue;
            }
            let mut candidates: Vec<PathBuf> = self
                .input(slot.key)
                .map(Path::to_owned)
                .into_iter()
                .collect();
            for extension in slot.extensions {
                let ending = format!(".{extension}");
                let matching: Vec<&PathBuf> = beside
                    .iter()
                    .filter(|file| file_name(file).to_lowercase().ends_with(&ending))
                    .collect();
                if let [only] = matching.as_slice() {
                    candidates.push((*only).clone());
                }
            }
            for candidate in candidates {
                inputs.push(ChosenInput {
                    key: slot.key,
                    path: candidate,
                });
                match self.load_inputs(&inputs) {
                    Ok(_) => break,
                    Err(error) => {
                        last_error = Some(error);
                        inputs.pop();
                    }
                }
            }
        }
        match self.load_inputs(&inputs) {
            Ok(reference) => {
                self.message = format!("Comparing with {}.", reference.tune_name);
                self.reference = Some(reference);
                self.compared_for = None;
                self.reference_table = None;
                self.mode = Mode::Compare;
            }
            Err(error) => self.error = last_error.unwrap_or(error),
        }
    }

    /// Bring the comparison up to date with the staged changes.
    pub fn refresh_comparison(&mut self) {
        let (Some(loaded), Some(reference)) = (&self.loaded, &self.reference) else {
            self.comparison = None;
            self.reference_table = None;
            return;
        };
        let now = (self.drafts.clone(), self.io_drafts.clone());
        if self.compared_for.as_ref() != Some(&now) || self.comparison.is_none() {
            self.comparison = Some(crate::compare::compare(
                loaded.document.as_ref(),
                reference.document.as_ref(),
                &self.drafts,
                &self.io_drafts,
            ));
            self.compared_for = Some(now);
        }
        let wanted = self.selected.as_ref();
        if self.reference_table.as_ref().map(|table| &table.summary.id) != wanted {
            self.reference_table = wanted.and_then(|id| reference.document.table(id).ok());
        }
    }

    /// Stage the other tune's values on the selected cells, or the whole
    /// table. Returns how many cells that changed.
    pub fn take_reference(&mut self, selected_only: bool) -> usize {
        let (Some(table), Some(other)) = (self.table.clone(), self.reference_table.clone()) else {
            return 0;
        };
        let values: Vec<(Site, String)> = table
            .cells
            .iter()
            .filter(|cell| cell.site[2] == self.plane)
            .filter(|cell| !selected_only || self.is_selected(cell.site))
            .filter_map(|cell| {
                let theirs = other.cell(cell.site)?.text.clone();
                (self.value(cell.site).as_ref() != Some(&theirs)).then_some((cell.site, theirs))
            })
            .collect();
        let count = values.len();
        if self.stage_values(values) { count } else { 0 }
    }

    /// Stage the other tune's table read at this tune's axis points, for
    /// when the two tables' axes differ. Returns how many cells changed.
    pub fn take_reference_fitted(&mut self) -> usize {
        let (Some(table), Some(other)) = (self.table.clone(), self.reference_table.clone()) else {
            return 0;
        };
        match crate::compare::fitted(&table, &other, self.plane) {
            Ok(values) => {
                let count = values.len();
                if self.stage_values(values) { count } else { 0 }
            }
            Err(problem) => {
                self.error = problem;
                0
            }
        }
    }

    /// The sample-rate ceilings the open tune's ECU can be watched at.
    pub fn live_rates(&self) -> Vec<f64> {
        self.loaded
            .as_ref()
            .map(|loaded| loaded.document.live_rates())
            .unwrap_or_default()
    }

    /// The file of values read from an ECU that the open tune is shown
    /// with, when it is.
    pub fn from_ecu(&self) -> Option<String> {
        self.loaded.as_ref()?;
        self.inputs
            .iter()
            .find(|input| input.key == ecuworkbench_core::ecu::FROM_ECU_INPUT)
            .map(|input| file_name(&input.path))
    }

    /// Whether the table on screen has staged values that can be written
    /// to a running ECU.
    pub fn can_send(&self) -> bool {
        match (&self.loaded, self.summary()) {
            (Some(loaded), Some(table)) => {
                loaded.document.can_send(&table.id)
                    && self
                        .drafts
                        .get(&table.id)
                        .is_some_and(|draft| !draft.is_empty())
            }
            _ => false,
        }
    }

    /// The table as the Review screen should read it: the open table, with
    /// what has been applied to the ECU as it went laid over it, so a
    /// correction is worked out from what the ECU holds now.
    pub fn reviewed_table(&self) -> Option<Table> {
        let mut table = self.table.clone()?;
        if self.auto.table.as_ref() == Some(&table.summary.id) {
            for cell in &mut table.cells {
                if let Some(text) = self.auto.applied.get(&cell.site) {
                    cell.text.clone_from(text);
                }
            }
        }
        Some(table)
    }

    /// Whether the live review of the table on screen can be applied to
    /// the ECU as it goes.
    pub fn can_auto(&self) -> bool {
        self.review_live
            && !self.review.knock.on
            && !self.review.map.on
            && !self.review.compared.on
            && self.review.settings.holds == crate::review::Holds::Amount
            && self.can_look()
    }

    /// Start applying the live review to the ECU as it goes. **This
    /// changes the ECU by itself from here on.**
    pub fn auto_start(&mut self) {
        self.auto.asked = false;
        self.error.clear();
        let Some(table) = self.table.clone() else {
            return;
        };
        if !self.can_auto() {
            return;
        }
        // Carrying on with the same table and the same ECU keeps what was
        // applied before. Anything else starts clean.
        let carrying_on =
            self.auto.table.as_ref() == Some(&table.summary.id) && self.ecu_holds.is_some();
        if !carrying_on {
            if self.staged_count() > 0 {
                self.error = "Save or revert the staged changes first: applying as it goes stages its own values on this table.".to_owned();
                return;
            }
            self.auto.forget();
            self.auto.table = Some(table.summary.id.clone());
            self.auto.base = table
                .cells
                .iter()
                .filter_map(|cell| Some((cell.site, cell.text.trim().parse().ok()?)))
                .collect();
        }
        // Carrying on is the same session. A fresh start is a new one,
        // and what is remembered of a cell that is no longer as it was
        // left is dropped.
        self.memory_now();
        if !(carrying_on && self.memory.in_session()) {
            let holds = self.auto.base.clone();
            let holds = match self.reviewed_table() {
                Some(table) if carrying_on => table
                    .cells
                    .iter()
                    .filter_map(|cell| Some((cell.site, cell.text.trim().parse().ok()?)))
                    .collect(),
                _ => holds,
            };
            self.memory.begin(&crate::watch::timestamp(), &holds);
        }
        self.auto.on = true;
        self.auto_filters();
        self.auto.last = Some(std::time::Instant::now());
        self.auto.note = "Gathering readings.".to_owned();
    }

    /// Bring up what is remembered for the table on screen in the ECU at
    /// the address typed, when that is not what is held already.
    pub fn memory_now(&mut self) {
        let file = match (&self.memory_folder, &self.selected) {
            (Some(folder), Some(table)) => Some(crate::memory::file_for(
                folder,
                &self.live.address,
                table.as_str(),
            )),
            _ => None,
        };
        if self.memory.file() == file.as_deref() {
            return;
        }
        self.memory.end();
        self.memory_forget_asked = false;
        self.memory = file.map_or_else(crate::memory::Memory::default, crate::memory::Memory::open);
    }

    pub fn auto_stop(&mut self) {
        self.memory.save();
        self.auto.on = false;
        self.auto.asked = false;
        self.auto_filters();
        self.auto.note = match self.auto.applied.len() {
            0 => String::new(),
            cells => format!(
                "Stopped. {cells} cells are as they were applied: staged here and held by the ECU until it is disconnected. Save as a new file to keep them."
            ),
        };
    }

    /// The tuner unticked the box. With "save in the ECU when I untick
    /// this" ticked and something applied, what the ECU now holds is
    /// saved in it, once the connection is free. Stopping for any other
    /// reason never saves.
    pub fn auto_stop_by_hand(&mut self) {
        let save =
            self.auto.on && self.auto.limits.save_when_stopped && !self.auto.applied.is_empty();
        self.auto_stop();
        if save {
            self.auto.save_due = true;
            self.auto.note = "Stopped. Saving in the ECU…".to_owned();
        }
    }

    /// Make the save that stopping by hand asked for, as soon as nothing
    /// else is being said to the ECU.
    fn auto_save_step(&mut self) {
        if !self.auto.save_due || self.auto.waiting.is_some() || self.live.is_fetching() {
            return;
        }
        self.auto.save_due = false;
        self.auto.note.clear();
        self.error.clear();
        let keep = self
            .loaded
            .as_ref()
            .map(|loaded| loaded.document.live_keep());
        match keep {
            Some(Ok(keep)) => {
                if self.live.save_in_the_ecu(keep) {
                    self.message = "Saving in the ECU…".to_owned();
                } else {
                    self.error = "Not connected to the ECU just now. Nothing was saved: what was applied is staged here and held by the ECU until the ignition goes off.".to_owned();
                }
            }
            Some(Err(error)) => self.error = error.message,
            None => {}
        }
    }

    /// What applying as it goes leaves out beyond a plain review: only
    /// while it is on, and as the tuner has it ticked at this moment.
    fn auto_filters(&mut self) {
        let limits = &self.auto.limits;
        let settings = &mut self.review.settings;
        settings.closed_loop_only = self.auto.on && limits.closed_loop_only;
        settings.after_throttle_seconds = match self.auto.on && limits.after_throttle {
            true => limits.after_throttle_seconds.max(0.0),
            false => 0.0,
        };
    }

    /// One look at whether there is anything to apply. Called once a
    /// frame by the Review screen while it is on.
    pub fn auto_step(&mut self) {
        self.auto_save_step();
        self.auto_filters();
        if !self.auto.on || self.auto.waiting.is_some() {
            return;
        }
        if !self.can_auto() || self.auto.table != self.selected {
            self.auto_stop();
            return;
        }
        let every = std::time::Duration::from_secs_f64(self.auto.limits.every.max(0.5));
        if self.auto.last.is_some_and(|last| last.elapsed() < every) || self.live.is_fetching() {
            return;
        }
        self.auto.last = Some(std::time::Instant::now());
        let limits = &self.auto.limits;
        if let Some(why) = self
            .live
            .hold_off(limits.hold_on_knock, limits.hold_on_warnings)
        {
            self.auto.note = format!("Holding off: {why}.");
            return;
        }
        let (Some(table), Some(loaded)) = (self.reviewed_table(), &self.loaded) else {
            return;
        };
        // For the memory of this session: what each cell asks for now,
        // and what the engine's temperatures are.
        for (cell, result) in &self.review.outcome.cells {
            let site = [cell[0], cell[1], self.plane];
            let holds = table
                .cell(site)
                .and_then(|cell| cell.text.trim().parse::<f64>().ok());
            if let Some(holds) = holds {
                self.memory.heard(
                    site,
                    holds,
                    (result.ratio - 1.0) * 100.0,
                    result.samples,
                    result.samples >= self.auto.limits.readings.max(1),
                    self.auto.limits.least,
                );
            }
        }
        self.memory.conditions(
            self.live
                .reads_now(&["coolant temperature", "engine coolant temperature", "clt"]),
            self.live.reads_now(&[
                "inlet air temperature",
                "intake air temperature",
                "air temperature",
                "iat",
            ]),
        );
        let values = crate::auto::next(
            &table,
            self.plane,
            &self.review.outcome.cells,
            &self.auto.base,
            &self.auto.limits,
        );
        if values.is_empty() {
            let stuck = self
                .auto
                .applied
                .iter()
                .filter(|(site, now)| {
                    let now = now.trim().parse().unwrap_or(f64::NAN);
                    self.auto.base.get(*site).is_some_and(|began| {
                        crate::auto::at_its_limit(*began, now, &self.auto.limits)
                    })
                })
                .count();
            let so_far = crate::auto::so_far(self.auto.written);
            let waiting =
                self.auto.limits.closed_loop_only && self.live.closed_loop_is_off() == Some(true);
            self.auto.note = match stuck {
                0 if waiting => format!(
                    "{so_far}Waiting: the ECU's closed loop is not running, so readings are not counted."
                ),
                0 => format!("{so_far}Gathering readings."),
                1 => format!("{so_far}One cell has gone as far as allowed."),
                stuck => format!("{so_far}{stuck} cells have gone as far as allowed."),
            };
            return;
        }
        let document = std::sync::Arc::clone(&loaded.document);
        // Staged on the tune as any other change, so it is saved as one.
        let on_screen = std::mem::replace(&mut self.mode, Mode::Tune);
        let staged = self.stage_values(values.clone());
        self.mode = on_screen;
        let Some(id) = self.selected.clone().filter(|_| staged) else {
            self.auto_stop();
            return;
        };
        let drafts = vec![TableDraft {
            changes: self.drafts.get(&id).cloned().unwrap_or_default(),
            table: id,
        }];
        self.auto.waiting = Some(values);
        self.live
            .send(document, drafts, None, self.ecu_holds.clone());
    }

    /// The ECU's answer to a round of values applied as it goes.
    fn auto_answered(
        &mut self,
        sent: Vec<(Site, String)>,
        read: Result<crate::live::Read, String>,
    ) {
        match read {
            Ok((_, fetched)) => {
                // The first change keeps what the ECU held before any.
                if self.put_back.is_none() {
                    self.put_back = fetched.earlier;
                }
                self.ecu_holds = Some(fetched.bytes);
                // Readings from before the change, and for a little
                // after, are of the old value: in the cells changed and
                // in the ones around them, which the ECU blends with.
                let from = self.live.newest_kept().unwrap_or(0.0) + self.auto.limits.settle;
                for (site, text) in &sent {
                    for (across, down) in [
                        (0, 0),
                        (0, 1),
                        (0, 2),
                        (1, 0),
                        (1, 1),
                        (1, 2),
                        (2, 0),
                        (2, 1),
                        (2, 2),
                    ] {
                        if let (Some(x), Some(y)) = (
                            (site[0] + across).checked_sub(1),
                            (site[1] + down).checked_sub(1),
                        ) {
                            self.auto.since.insert([x, y], from);
                        }
                    }
                    let before = self
                        .auto
                        .applied
                        .get(site)
                        .and_then(|text| text.trim().parse::<f64>().ok())
                        .or_else(|| self.auto.base.get(site).copied());
                    if let (Some(before), Ok(after)) = (before, text.trim().parse::<f64>()) {
                        self.memory.wrote(*site, before, after);
                    }
                    self.auto.applied.insert(*site, text.clone());
                }
                self.memory.save();
                self.review.settings.since.clone_from(&self.auto.since);
                self.auto.written += sent.len();
                self.auto.note = format!(
                    "{}{} just now.",
                    crate::auto::so_far(self.auto.written),
                    sent.len()
                );
            }
            Err(error) => {
                self.auto.on = false;
                self.auto.note.clear();
                self.error = format!(
                    "Applying to the ECU stopped: {error} What it was about to write is staged on the table but is not in the ECU. \"Connection details\" has what was said."
                );
            }
        }
    }

    /// Whether the table on screen can be read afresh from the ECU that
    /// is connected.
    pub fn can_look(&self) -> bool {
        match (&self.loaded, self.summary()) {
            (Some(loaded), Some(table)) => {
                loaded.document.can_send(&table.id)
                    && self.live.status() == crate::live::Status::Connected
            }
            _ => false,
        }
    }

    /// Read the table on screen from the connected ECU and show what it
    /// holds now. Nothing in the ECU is changed.
    pub fn live_look(&mut self) {
        self.error.clear();
        let Some(loaded) = &self.loaded else {
            return;
        };
        if self.staged_count() > 0 {
            self.error = "Save or revert the staged changes first: after reading, the tune is opened again as the ECU holds it.".to_owned();
            return;
        }
        if self.live.look(std::sync::Arc::clone(&loaded.document)) {
            self.message = "Reading the fuel table from the ECU…".to_owned();
            self.sending = true;
            self.looking = true;
        }
    }

    /// An ECU that has been away (the ignition off, the lead out) comes
    /// back holding what it has saved, not what was sent to it. When
    /// something had been sent, read the table again so the screen does
    /// not go on showing values the ECU no longer holds.
    fn after_the_ecu_came_back(&mut self) {
        let now = self.live.shared.lock().expect("live state").reconnects;
        let before = std::mem::replace(&mut self.came_back, now);
        // Values applied as it went were never opened as the tune. Once
        // the connection that sent them is gone they are only staged
        // here: the ECU is taken to hold what it has saved again. (A send
        // checks what the ECU holds first, so nothing rests on that.)
        let gone = now > before || self.live.status() != crate::live::Status::Connected;
        if gone && (self.ecu_holds.is_some() || self.auto.on) {
            let had = !self.auto.applied.is_empty();
            self.auto.forget();
            self.memory.end();
            self.ecu_holds = None;
            self.put_back = None;
            self.review.settings.since.clear();
            if had {
                self.error = "The connection to the ECU was lost or closed, so it holds what it has saved again. What had been applied is still staged here: save it as a new file, or connect and \"Send to the ECU…\" to put it in again.".to_owned();
            }
            return;
        }
        if now <= before || self.put_back.is_none() {
            return;
        }
        if self.staged_count() == 0 {
            self.live_look();
        } else {
            self.error = "The ECU went away and came back. What was sent to it before is most likely gone: it holds what it has saved. Save or revert the staged changes, then press \"Read from the ECU\" to see.".to_owned();
        }
    }

    /// Write the staged values of the table on screen to the running ECU.
    /// **This changes the ECU.** Each value is checked before and after.
    pub fn live_send(&mut self) {
        self.send_asked = false;
        self.error.clear();
        let (Some(loaded), Some(table)) = (&self.loaded, self.summary()) else {
            return;
        };
        if self.live.address.trim().is_empty() {
            self.error = "Find the ECU on the Live screen first.".to_owned();
            return;
        }
        // The tune is opened again as the ECU then holds it, which would
        // drop anything staged elsewhere.
        let elsewhere = self
            .drafts
            .iter()
            .any(|(id, draft)| *id != table.id && !draft.is_empty())
            || !self.io_drafts.is_empty();
        if elsewhere {
            self.error = "Other tables have staged changes too. Save or revert those first: after sending, the tune is opened again as the ECU holds it.".to_owned();
            return;
        }
        let drafts = vec![TableDraft {
            table: table.id.clone(),
            changes: self.drafts.get(&table.id).cloned().unwrap_or_default(),
        }];
        self.message = "Writing to the ECU and reading each value back…".to_owned();
        self.sending = true;
        self.live.send(
            std::sync::Arc::clone(&loaded.document),
            drafts,
            None,
            self.ecu_holds.clone(),
        );
    }

    /// Put the ECU's fuel table back as it was before the last send.
    pub fn live_put_back(&mut self) {
        self.error.clear();
        let (Some(loaded), Some(earlier)) = (&self.loaded, self.put_back.clone()) else {
            return;
        };
        // What was applied as it went is staged here and held by the
        // ECU: putting back is the way to drop both.
        if self.staged_count() > 0 && self.ecu_holds.is_none() {
            self.error =
                "Save or revert the staged changes first: after putting back, the tune is opened again as the ECU holds it.".to_owned();
            return;
        }
        self.auto.on = false;
        self.message = "Putting the ECU back as it was…".to_owned();
        self.sending = true;
        self.putting_back = true;
        self.live.send(
            std::sync::Arc::clone(&loaded.document),
            Vec::new(),
            Some(earlier),
            self.ecu_holds.clone(),
        );
    }

    /// Whether "Save in the ECU…" is worth showing: connected, with the
    /// table that can be sent open.
    pub fn can_keep(&self) -> bool {
        self.can_look()
    }

    /// The first press of "Save in the ECU…": work out what would be
    /// handed over and ask a second time, or say why it cannot be done.
    pub fn keep_ask(&mut self) {
        self.error.clear();
        let Some(loaded) = &self.loaded else {
            return;
        };
        match loaded.document.live_keep() {
            Ok(keep) => self.keep_asked = Some(std::sync::Arc::new(keep)),
            Err(error) => self.error = error.message,
        }
    }

    /// Have the connected ECU save what it holds now. **This writes the
    /// ECU's permanent memory.**
    pub fn live_keep(&mut self) {
        self.error.clear();
        let Some(keep) = self.keep_asked.take() else {
            return;
        };
        self.auto.on = false;
        let keep = ecuworkbench_core::ecu::Keep {
            file: keep.file.clone(),
            serial: keep.serial,
        };
        if self.live.save_in_the_ecu(keep) {
            self.message = "Saving in the ECU…".to_owned();
        } else {
            self.error = "Not connected to the ECU just now. Nothing was saved.".to_owned();
        }
    }

    /// Say what came of a save in the ECU, once it has finished.
    pub fn take_kept(&mut self) {
        let Some(outcome) = self.live.kept() else {
            return;
        };
        match outcome {
            Ok(kept) => {
                // What the ECU holds is now what it will hold after the
                // ignition has been off: there is nothing to put back to.
                self.put_back = None;
                let whose = if kept.its_own_file {
                    "It was handed back its own file, read from it first."
                } else {
                    "It was handed the file from the open archive."
                };
                self.message = format!(
                    "The ECU answered yes to the save. {whose} To be sure, switch the ignition off and on and press \"Read from the ECU\". M1 Tune will fetch the tune from the ECU when it next connects."
                );
            }
            Err(error) => {
                self.message.clear();
                self.error = format!("{error} \"Connection details\" has what was said.");
            }
        }
    }

    /// Whether the open tune's values can be read out of an ECU.
    pub fn can_fetch(&self) -> bool {
        self.loaded
            .as_ref()
            .is_some_and(|loaded| loaded.document.can_fetch())
    }

    /// Read the values the ECU holds now. Nothing in the ECU is changed.
    pub fn live_fetch(&mut self) {
        self.error.clear();
        if let Some(loaded) = &self.loaded {
            self.message = "Reading the tune from the ECU…".to_owned();
            self.live.fetch(std::sync::Arc::clone(&loaded.document));
            return;
        }
        // No tune open: the packages folder has to say what the ECU's
        // values are.
        let Some(folder) = self.packages_folder() else {
            self.error =
                "Reading an ECU with no tune open needs the packages folder, which is kept beside the program.".to_owned();
            return;
        };
        let _ = std::fs::create_dir_all(&folder);
        self.message = "Asking the ECU what it runs, then reading its tune…".to_owned();
        self.live.fetch_whole(files_under(&folder, 2));
    }

    /// Where packages are kept for reading an ECU with no tune open: a
    /// folder beside the program.
    pub fn packages_folder(&self) -> Option<PathBuf> {
        self.base.as_ref().map(|base| base.join("packages"))
    }

    /// Take what was read out of the ECU, when it has arrived: keep it as
    /// a new file beside the tune and open the tune with those values.
    /// Call it each time the Live screen is drawn.
    pub fn take_fetched(&mut self) {
        self.after_the_ecu_came_back();
        self.take_kept();
        let Some(read) = self.live.fetched() else {
            return;
        };
        if let Some(sent) = self.auto.waiting.take() {
            self.auto_answered(sent, read);
            return;
        }
        let looked = std::mem::take(&mut self.looking);
        let put_back = std::mem::take(&mut self.putting_back);
        let (describes, fetched) = match read {
            Ok(read) => {
                if put_back {
                    self.memory.undo();
                }
                read
            }
            Err(error) => {
                self.sending = false;
                self.message.clear();
                let folder = match (&self.loaded, self.packages_folder()) {
                    (None, Some(folder)) => {
                        format!(" The packages folder is {}.", folder.display())
                    }
                    _ => String::new(),
                };
                self.error = format!("{error}{folder} \"Connection details\" has what was said.");
                return;
            }
        };
        // With a tune open the values go beside it. With none, the file
        // that describes them is one of the kept packages, and the values
        // go in a folder of their own beside the program.
        let whole = describes.is_some();
        let Some(tune) = describes.or_else(|| {
            self.inputs
                .iter()
                .find(|input| input.key == "tune")
                .map(|input| input.path.clone())
        }) else {
            return;
        };
        let stem = tune
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
        let name = format!(
            "{stem} from the ECU {}.{}",
            crate::watch::timestamp(),
            fetched.ending
        );
        let kept = match (&self.base, whole) {
            (Some(base), true) => base.join("from the ECU").join(name),
            _ => tune.with_file_name(name),
        };
        if let Some(folder) = kept.parent() {
            let _ = std::fs::create_dir_all(folder);
        }
        if let Err(error) = std::fs::write(&kept, &fetched.bytes) {
            self.message.clear();
            self.error = format!("Cannot keep what was read as {}: {error}", kept.display());
            return;
        }
        let others: Vec<ChosenInput> = self
            .inputs
            .iter()
            .filter(|input| input.key != "tune" && input.key != fetched.input)
            .cloned()
            .collect();
        let mut extra = others;
        extra.push(ChosenInput {
            key: fetched.input,
            path: kept.clone(),
        });
        let described = if whole {
            format!(" {} says what each value is.", file_name(&tune))
        } else {
            String::new()
        };
        // After a send the tuner is at a table: stay on it.
        let sent = std::mem::take(&mut self.sending);
        // A look that found the ECU as it was leaves a put-back on offer.
        let still = self
            .put_back
            .clone()
            .filter(|_| looked && fetched.differing == 0);
        let (was_on, was_at) = (self.mode, self.summary().map(|table| table.id.clone()));
        self.open_tune(tune, extra);
        if self.error.is_empty() {
            self.message = format!(
                "{} What is open now is what the ECU holds, kept as {}.{described}",
                fetched.remark,
                file_name(&kept)
            );
            self.put_back = fetched.earlier.or(still);
            // The tune is the ECU's own, so go straight on to its live
            // data: nothing more to choose.
            self.mode = Mode::Live;
            if sent {
                self.mode = was_on;
                if let Some(table) = was_at {
                    self.select_table(table);
                }
            }
            self.live_connect(false);
        }
    }

    /// Look for the open tune's kind of ECU on the cable.
    pub fn live_find(&mut self) {
        match &self.loaded {
            Some(loaded) => self.live.find(std::sync::Arc::clone(&loaded.document)),
            None => self.live.find_any(),
        }
    }

    pub fn live_connect(&mut self, pretend: bool) {
        let Some(loaded) = &self.loaded else {
            return;
        };
        let document = std::sync::Arc::clone(&loaded.document);
        if pretend {
            self.live.connect_pretend(document);
        } else {
            self.live.connect(document);
        }
    }

    /// The open table as a spreadsheet file, laid out as on screen, with any
    /// staged values in place.
    pub fn table_csv(&self) -> Option<String> {
        let table = self.table.as_ref()?;
        let [columns, rows, layers] = table.shape();
        let axis = |role| table.axes.iter().find(|axis| axis.role == role);
        let field = |text: &str| {
            if text.contains([',', '"', '\n']) {
                format!("\"{}\"", text.replace('"', "\"\""))
            } else {
                text.to_owned()
            }
        };
        let order = crate::ui::row_order(table, rows);
        let mut out = format!(
            "unitune table,{},{}\r\n",
            field(&full_name(&table.summary)),
            field(&table.summary.unit)
        );
        for layer in 0..layers as u64 {
            if layers > 1 {
                let label = axis(AxisRole::Z)
                    .and_then(|axis| axis.labels.get(layer as usize))
                    .cloned()
                    .unwrap_or_default();
                out.push_str(&format!("layer,{},{}\r\n", layer + 1, field(&label)));
            }
            let corner = format!(
                "{} \\ {}",
                axis(AxisRole::Y).map_or("", |axis| axis.name.as_str()),
                axis(AxisRole::X).map_or("", |axis| axis.name.as_str())
            );
            let mut line = vec![field(&corner)];
            for column in 0..columns {
                line.push(field(
                    axis(AxisRole::X)
                        .and_then(|axis| axis.labels.get(column))
                        .map_or("", String::as_str),
                ));
            }
            out.push_str(&line.join(","));
            out.push_str("\r\n");
            for stored in &order {
                let mut line = vec![field(
                    axis(AxisRole::Y)
                        .and_then(|axis| axis.labels.get(*stored as usize))
                        .map_or("", String::as_str),
                )];
                for column in 0..columns as u64 {
                    let site = [column, *stored, layer];
                    let value = self
                        .drafts
                        .get(&table.summary.id)
                        .and_then(|draft| draft.get(&site).cloned())
                        .or_else(|| table.cell(site).map(|cell| cell.text.clone()))
                        .unwrap_or_default();
                    line.push(field(&value));
                }
                out.push_str(&line.join(","));
                out.push_str("\r\n");
            }
        }
        Some(out)
    }

    pub fn export_table_csv(&mut self, path: &Path) {
        self.error.clear();
        let Some(text) = self.table_csv() else {
            return;
        };
        match write_new(path, text.as_bytes()) {
            Ok(()) => self.message = format!("Saved the table as {}.", file_name(path)),
            Err(error) => self.error = format!("Cannot save {}: {error}", path.display()),
        }
    }

    /// Stage the values in a spreadsheet file onto the open table. The file
    /// must be the same size and have the same headings, as one saved from
    /// this table has. Returns how many cells changed.
    pub fn import_table_csv(&mut self, text: &str) -> Result<usize, String> {
        let table = self.table.clone().ok_or("Open a table first.")?;
        let [columns, rows, layers] = table.shape();
        let axis = |role| table.axes.iter().find(|axis| axis.role == role);
        let same = |a: &str, b: &str| match (a.trim().parse::<f64>(), b.trim().parse::<f64>()) {
            (Ok(a), Ok(b)) => (a - b).abs() <= 1e-6 * a.abs().max(b.abs()).max(1.0),
            _ => a.trim().eq_ignore_ascii_case(b.trim()),
        };
        let lines: Vec<Vec<String>> = text
            .lines()
            .map(csv_fields)
            .filter(|fields| fields.iter().any(|field| !field.trim().is_empty()))
            .filter(|fields| {
                let first = fields[0].trim().to_lowercase();
                first != "unitune table" && first != "layer"
            })
            .collect();
        // Each layer is a heading line and then one line a row.
        if lines.len() != layers * (rows + 1) {
            return Err(format!(
                "The file has {} lines of values; this table needs {} ({} rows{}).",
                lines.len().saturating_sub(layers.min(lines.len())),
                layers * rows,
                rows,
                if layers > 1 {
                    format!(" in each of {layers} layers")
                } else {
                    String::new()
                }
            ));
        }
        let order = crate::ui::row_order(&table, rows);
        let mut values = Vec::new();
        for layer in 0..layers {
            let block = &lines[layer * (rows + 1)..(layer + 1) * (rows + 1)];
            if block.iter().any(|line| line.len() < columns + 1) {
                return Err(format!(
                    "A line is too short; this table is {columns} values wide."
                ));
            }
            if let Some(across) = axis(AxisRole::X) {
                let fits = across
                    .labels
                    .iter()
                    .zip(&block[0][1..])
                    .all(|(mine, theirs)| same(mine, theirs));
                if !fits {
                    return Err("The column headings are not this table's.".to_owned());
                }
            }
            for (line, stored) in block[1..].iter().zip(&order) {
                if let Some(down) = axis(AxisRole::Y)
                    && !same(&down.labels[*stored as usize], &line[0])
                {
                    return Err("The row headings are not this table's.".to_owned());
                }
                for column in 0..columns {
                    let site = [column as u64, *stored, layer as u64];
                    let text = line[column + 1].trim();
                    if self.value(site).is_none_or(|now| !same(&now, text)) {
                        values.push((site, text.to_owned()));
                    }
                }
            }
        }
        let count = values.len();
        if count == 0 {
            return Ok(0);
        }
        // Staged through the same checks as typing, all or nothing.
        let mode = self.mode;
        self.mode = Mode::Tune;
        let staged = self.stage_values(values);
        self.mode = mode;
        if staged {
            Ok(count)
        } else {
            Err(std::mem::take(&mut self.error))
        }
    }

    /// Where copies of this tune's saved versions are kept: beside the
    /// program when its settings live there, else beside the tune.
    pub fn saves_folder(&self) -> Option<PathBuf> {
        let tune = self.input("tune")?;
        let stem = tune.file_stem()?.to_string_lossy().into_owned();
        let home = match &self.base {
            Some(base) => base.join("history"),
            None => tune.parent()?.join("unitune-history"),
        };
        Some(home.join(stem))
    }

    /// Keep a copy of what was just saved, with what was changed.
    fn keep_version(&mut self, saved_as: &Path, bytes: &[u8], cells: usize) {
        let Some(folder) = self.saves_folder() else {
            return;
        };
        let names: BTreeMap<&TableId, String> = self
            .loaded
            .iter()
            .flat_map(|loaded| &loaded.tables)
            .map(|table| (&table.id, full_name(table).replace('.', " ")))
            .collect();
        let mut changed: Vec<String> = self
            .drafts
            .keys()
            .filter_map(|id| names.get(id).cloned())
            .collect();
        if !self.io_drafts.is_empty() {
            changed.push("Inputs and outputs".to_owned());
        }
        let when = crate::watch::timestamp();
        let name = file_name(saved_as);
        let file = (1..100)
            .map(|copy| match copy {
                1 => folder.join(format!("{when} {name}")),
                _ => folder.join(format!("{when} ({copy}) {name}")),
            })
            .find(|path| !path.exists());
        let Some(file) = file else {
            return;
        };
        let kept = std::fs::create_dir_all(&folder).and_then(|()| write_new(&file, bytes));
        if kept.is_ok() {
            self.saves.push(SavedVersion {
                when,
                file,
                cells,
                changed,
                note: std::mem::take(&mut self.save_note)
                    .replace(['\t', '\n', '\r'], " ")
                    .trim()
                    .to_owned(),
            });
            let _ = write_saves(&folder, &self.saves);
        }
    }

    /// Write a note against a saved version.
    pub fn set_save_note(&mut self, index: usize, note: &str) {
        let folder = self.saves_folder();
        if let (Some(saved), Some(folder)) = (self.saves.get_mut(index), folder) {
            saved.note = note.to_owned();
            let _ = write_saves(&folder, &self.saves);
        }
    }

    /// Where recordings go: a folder beside the program when its settings
    /// live there, else beside the tune.
    pub fn captures_folder(&self) -> Option<PathBuf> {
        self.base
            .clone()
            .or_else(|| self.input("tune")?.parent().map(Path::to_owned))
            .map(|folder| folder.join("captures"))
    }

    /// Bring the Review screen's copy of the live data up to date, at most
    /// every two seconds. Returns whether there is any.
    pub fn refresh_live_log(&mut self) -> bool {
        let due = self
            .live_log_at
            .is_none_or(|at| at.elapsed() >= std::time::Duration::from_secs(2));
        if due && self.live.status() == crate::live::Status::Connected {
            self.live_log_at = Some(std::time::Instant::now());
            let current = self.live_log.as_ref().and_then(|log| log.live_version);
            if let Some((capture, version)) = self.live.kept_capture()
                && current != Some(version)
                && let Ok(mut log) = crate::logs::LogView::from_capture(capture, "Live data".into())
            {
                log.live_version = Some(version);
                self.live_log = Some(log);
            }
        }
        self.live_log.is_some()
    }

    /// Turn the Logs screen to the live data: the channels with a tile
    /// on the Live screen as graphs, the newest reading at the right.
    /// The log that was open is put aside.
    pub fn logs_follow_live(&mut self) {
        if !self.logs_live {
            self.log_parked = Some((self.log.take(), self.log_path.take()));
            self.logs_live = true;
        }
        let pinned: Vec<usize> = {
            let shared = self.live.shared.lock().expect("live state");
            shared
                .channels
                .iter()
                .enumerate()
                .filter(|(_, channel)| self.live.pinned.contains(&channel.name))
                .map(|(index, _)| index)
                .collect()
        };
        self.live.keep(pinned.iter().copied());
        if let Some(log) = &mut self.log {
            for index in pinned {
                if !log.shown.contains(&index) {
                    log.shown.push(index);
                }
            }
        } else {
            self.logs_live_shown = pinned;
        }
        self.logs_live_at = None;
        self.refresh_logs_live();
    }

    /// Back to the log that was open before.
    pub fn logs_opened_log(&mut self) {
        if std::mem::take(&mut self.logs_live)
            && let Some((log, path)) = self.log_parked.take()
        {
            self.logs_live_shown = self
                .log
                .as_ref()
                .map(|log| log.shown.clone())
                .unwrap_or_default();
            self.log = log;
            self.log_path = path;
        }
    }

    /// Whether there is a log put aside to go back to.
    pub fn has_parked_log(&self) -> bool {
        self.log_parked
            .as_ref()
            .is_some_and(|(log, _)| log.is_some())
    }

    /// Bring the Logs screen's live data up to date, twice a second while
    /// connected. What the tuner has set up on it is carried over.
    pub fn refresh_logs_live(&mut self) {
        if !self.logs_live {
            return;
        }
        // Every graph asked for is kept from now on.
        let shown = match &self.log {
            Some(log) => log.shown.clone(),
            None => self.logs_live_shown.clone(),
        };
        self.live.keep(shown.iter().copied());
        let due = self
            .logs_live_at
            .is_none_or(|at| at.elapsed() >= std::time::Duration::from_millis(500));
        if !due || self.live.status() != crate::live::Status::Connected {
            return;
        }
        self.logs_live_at = Some(std::time::Instant::now());
        let current = self.log.as_ref().and_then(|log| log.live_version);
        let Some((capture, version)) = self.live.kept_capture() else {
            return;
        };
        if current == Some(version) {
            return;
        }
        let Ok(mut log) = crate::logs::LogView::from_capture(capture, "Live data".into()) else {
            return;
        };
        log.live_version = Some(version);
        match &self.log {
            Some(earlier) => log.carry_on_from(earlier),
            None => {
                log.shown = std::mem::take(&mut self.logs_live_shown);
                log.show_the_last(30.0);
                for index in log.shown.clone() {
                    log.ensure(index);
                }
            }
        }
        self.log = Some(log);
    }

    /// Start the live review again from nothing.
    pub fn restart_live_review(&mut self) {
        self.auto.since.clear();
        self.review.settings.since.clear();
        self.live.forget_kept();
        self.live_log = None;
        self.live_log_at = None;
        self.review.edits.clear();
    }

    pub fn live_record(&mut self) {
        self.error.clear();
        let (Some(folder), Some(loaded)) = (self.captures_folder(), &self.loaded) else {
            return;
        };
        if let Err(error) = self.live.record(&folder, &loaded.tune_name) {
            self.error = error;
        }
    }

    pub fn select_table(&mut self, id: TableId) {
        if self.selected.as_ref() != Some(&id) {
            self.selected = Some(id);
            self.refresh_table();
        }
    }

    fn refresh_table(&mut self) {
        self.table = None;
        self.table_error.clear();
        self.clear_selection();
        self.choices.clear();
        self.plane = 0;
        let (Some(loaded), Some(id)) = (&self.loaded, &self.selected) else {
            return;
        };
        self.choices = loaded.document.choices(id);
        match loaded.document.table(id) {
            Ok(table) => self.table = Some(table),
            Err(error) => self.table_error = error.message,
        }
    }

    /// The first time the Review screen opens for a tune, move to its main
    /// fuel table unless one is already selected.
    pub fn pick_review_table(&mut self) {
        let Some(loaded) = &self.loaded else {
            return;
        };
        if self.review_picked.as_ref() == Some(&loaded.tune_name) {
            return;
        }
        self.review_picked = Some(loaded.tune_name.clone());
        let fuel = |table: &TableSummary| {
            let name = full_name(table).to_lowercase();
            [
                "engine.efficiency.value",
                "engine efficiency",
                "ve table 1",
                "ve table",
                "base fuel",
            ]
            .iter()
            .position(|wanted| name.contains(wanted))
        };
        if self.summary().is_some_and(|table| fuel(table).is_some()) {
            return;
        }
        let best = loaded
            .tables
            .iter()
            .filter_map(|table| Some((fuel(table)?, table.name.len(), table.id.clone())))
            .min();
        if let Some((_, _, id)) = best {
            self.select_table(id);
        }
    }

    /// Bring up the main ignition timing table, for the knock review,
    /// unless a timing table is already the one chosen.
    pub fn pick_timing_table(&mut self) {
        let Some(loaded) = &self.loaded else {
            return;
        };
        let timing = |table: &TableSummary| {
            let name = full_name(table).to_lowercase();
            [
                "ignition.timing.main",
                "ignition timing main",
                "ignition table",
                "spark table",
                "ignition advance",
                "ignition.timing",
                "ignition timing",
            ]
            .iter()
            .position(|wanted| name.contains(wanted))
        };
        if self.summary().is_some_and(|table| timing(table).is_some()) {
            return;
        }
        let best = loaded
            .tables
            .iter()
            .filter(|table| !table.single)
            .filter_map(|table| Some((timing(table)?, table.name.len(), table.id.clone())))
            .min();
        if let Some((_, _, id)) = best {
            self.before_knock = self.selected.clone().map(|was| (was, id.clone()));
            self.select_table(id);
        }
    }

    /// Leaving the knock review: go back to the table it replaced, unless
    /// the tuner has chosen another table since.
    pub fn back_from_timing_table(&mut self) {
        if let Some((was, brought)) = self.before_knock.take()
            && self.selected.as_ref() == Some(&brought)
        {
            self.select_table(was);
        }
    }

    pub fn summary(&self) -> Option<&TableSummary> {
        let id = self.selected.as_ref()?;
        self.loaded
            .as_ref()?
            .tables
            .iter()
            .find(|table| &table.id == id)
    }

    pub fn clear_selection(&mut self) {
        self.cell = None;
        self.corner = None;
        self.editing = None;
    }

    /// Select one cell.
    pub fn select_cell(&mut self, site: Site) {
        self.cell = Some(site);
        self.corner = Some(site);
        self.editing = None;
        self.error.clear();
    }

    /// Stretch the selection from the active cell to another cell.
    pub fn extend_to(&mut self, site: Site) {
        if self.cell.is_some() {
            self.corner = Some(site);
            self.editing = None;
        } else {
            self.select_cell(site);
        }
    }

    /// Inclusive `(x, y)` index ranges of the selected rectangle.
    pub fn selection(&self) -> Option<([u64; 2], [u64; 2])> {
        let (a, b) = (self.cell?, self.corner.or(self.cell)?);
        Some((
            [a[0].min(b[0]), a[0].max(b[0])],
            [a[1].min(b[1]), a[1].max(b[1])],
        ))
    }

    pub fn is_selected(&self, site: Site) -> bool {
        self.cell.is_some_and(|active| active[2] == site[2])
            && self.selection().is_some_and(|(x, y)| {
                (x[0]..=x[1]).contains(&site[0]) && (y[0]..=y[1]).contains(&site[1])
            })
    }

    pub fn selected_sites(&self) -> Vec<Site> {
        let (Some(active), Some((x, y))) = (self.cell, self.selection()) else {
            return Vec::new();
        };
        (y[0]..=y[1])
            .flat_map(|row| (x[0]..=x[1]).map(move |column| [column, row, active[2]]))
            .collect()
    }

    /// Move the active cell by whole cells, staying inside the table.
    pub fn move_by(&mut self, dx: i64, dy: i64, extend: bool) {
        let (Some(table), Some(active)) = (&self.table, self.cell) else {
            return;
        };
        let shape = table.shape();
        let from = if extend {
            self.corner.unwrap_or(active)
        } else {
            active
        };
        let step = |value: u64, delta: i64, extent: usize| {
            value
                .saturating_add_signed(delta)
                .min(extent.saturating_sub(1) as u64)
        };
        let to = [
            step(from[0], dx, shape[0]),
            step(from[1], dy, shape[1]),
            active[2],
        ];
        if extend {
            self.extend_to(to);
        } else {
            self.select_cell(to);
        }
    }

    /// The staged value at a site, or the original when nothing is staged.
    pub fn value(&self, site: Site) -> Option<String> {
        if self.mode == Mode::Review {
            return self.review.shown(self.table.as_ref()?, site);
        }
        self.staged(site).map(str::to_owned).or_else(|| {
            self.table
                .as_ref()?
                .cell(site)
                .map(|cell| cell.text.clone())
        })
    }

    pub fn staged(&self, site: Site) -> Option<&str> {
        self.drafts
            .get(self.selected.as_ref()?)?
            .get(&site)
            .map(String::as_str)
    }

    /// Stage one typed value on every selected cell. Each cell is validated
    /// by the plugin first, and nothing is staged unless all of them pass.
    pub fn stage_text(&mut self, text: &str) {
        let values = self
            .selected_sites()
            .into_iter()
            .map(|site| (site, text.trim().to_owned()))
            .collect();
        self.stage_values(values);
    }

    /// Stage a value per cell, all or nothing. Returns whether they staged.
    pub fn stage_values(&mut self, values: Vec<(Site, String)>) -> bool {
        self.error.clear();
        let (Some(loaded), Some(id), Some(table)) = (&self.loaded, &self.selected, &self.table)
        else {
            return false;
        };
        if values.is_empty() {
            return false;
        }
        if let EditPolicy::ReadOnly { reason } = &table.summary.edit {
            self.error = format!("This table is view only. {reason}");
            return false;
        }
        let mut staged = Vec::with_capacity(values.len());
        for (site, text) in &values {
            let Some(cell) = table.cell(*site) else {
                self.error = "That reaches past the edge of the table.".into();
                return false;
            };
            if !cell.editable {
                self.error = "The selection includes a view-only cell.".into();
                return false;
            }
            match loaded.document.normalize(id, *site, text) {
                Ok(stored) => staged.push((*site, stored == cell.text, stored)),
                Err(error) => {
                    self.error = error.message;
                    return false;
                }
            }
        }
        if self.mode == Mode::Review {
            // On the Review screen a value is the tuner's own figure for
            // that cell. It reaches the tune when the review is applied.
            for (site, _, stored) in staged {
                self.review.edits.insert([site[0], site[1]], stored);
            }
            return true;
        }
        let mut draft = self.drafts.get(id).cloned().unwrap_or_default();
        for (site, original, stored) in staged {
            if original {
                draft.remove(&site);
            } else {
                draft.insert(site, stored);
            }
        }
        if draft.is_empty() {
            self.drafts.remove(id);
        } else {
            self.drafts.insert(id.clone(), draft);
        }
        true
    }

    fn number(&self, site: Site) -> Option<f64> {
        self.value(site)?.trim().parse::<f64>().ok()
    }

    /// Change the selected cells the way M1 Tune's Adjust menu does.
    pub fn adjust(&mut self, adjust: Adjust) {
        self.error.clear();
        self.editing = None;
        let sites = self.selected_sites();
        let (Some(table), Some((xs, ys))) = (&self.table, self.selection()) else {
            return;
        };
        let mut current = BTreeMap::new();
        let mut decimals = 0usize;
        for site in &sites {
            let Some(text) = self.value(*site) else {
                return;
            };
            let Ok(number) = text.trim().parse::<f64>() else {
                self.error = "The selection includes a cell that is not a number.".into();
                return;
            };
            let places = text
                .trim()
                .split_once('.')
                .map_or(0, |(_, part)| part.len());
            decimals = decimals.max(places.min(6));
            current.insert(*site, number);
        }
        // Where a row or column sits, by its axis value when that is a number.
        let positions = |role: AxisRole, count: usize| -> Vec<f64> {
            table
                .axes
                .iter()
                .find(|axis| axis.role == role)
                .and_then(|axis| {
                    axis.labels
                        .iter()
                        .map(|label| label.trim().parse::<f64>().ok())
                        .collect::<Option<Vec<f64>>>()
                })
                .filter(|values| values.len() == count)
                .unwrap_or_else(|| (0..count).map(|index| index as f64).collect())
        };
        let shape = table.shape();
        let (px, py) = (
            positions(AxisRole::X, shape[0]),
            positions(AxisRole::Y, shape[1]),
        );
        let share = |axis: &[f64], range: [u64; 2], at: u64| {
            let (from, to) = (axis[range[0] as usize], axis[range[1] as usize]);
            if to == from {
                0.0
            } else {
                (axis[at as usize] - from) / (to - from)
            }
        };
        let digit = 10f64.powi(-(decimals as i32));
        let results: Vec<(Site, f64)> = sites
            .iter()
            .map(|site| {
                let (x, y, plane) = (site[0], site[1], site[2]);
                let old = current[site];
                let at = |x: u64, y: u64| current[&[x, y, plane]];
                let across = |y: u64| {
                    let t = share(&px, xs, x);
                    at(xs[0], y) + (at(xs[1], y) - at(xs[0], y)) * t
                };
                let new = match adjust {
                    Adjust::Step { up, pace } => {
                        let count = match (pace, decimals) {
                            (Pace::Slow, _) => 1.0,
                            (Pace::Normal, 0) => 5.0,
                            (Pace::Normal, _) => 10.0,
                            (Pace::Fast, 0) => 25.0,
                            (Pace::Fast, _) => 50.0,
                        };
                        old + if up { digit * count } else { -digit * count }
                    }
                    Adjust::Scale { multiply, add } => old * multiply + add,
                    Adjust::InterpolateAcross => across(y),
                    Adjust::InterpolateDown => {
                        at(x, ys[0]) + (at(x, ys[1]) - at(x, ys[0])) * share(&py, ys, y)
                    }
                    Adjust::Interpolate => {
                        across(ys[0]) + (across(ys[1]) - across(ys[0])) * share(&py, ys, y)
                    }
                    Adjust::Smooth => {
                        let around: Vec<f64> = [(-1i64, 0i64), (1, 0), (0, -1), (0, 1)]
                            .iter()
                            .filter_map(|(dx, dy)| {
                                let (nx, ny) =
                                    (x.checked_add_signed(*dx)?, y.checked_add_signed(*dy)?);
                                self.number([nx, ny, plane])
                            })
                            .collect();
                        if around.is_empty() {
                            old
                        } else {
                            (old + around.iter().sum::<f64>() / around.len() as f64) / 2.0
                        }
                    }
                };
                (*site, new)
            })
            .collect();
        if results.iter().any(|(_, value)| !value.is_finite()) {
            self.error = "That gives a value that is not a number.".into();
            return;
        }
        let values = results
            .into_iter()
            .map(|(site, value)| (site, format!("{value:.decimals$}")))
            .collect();
        self.stage_values(values);
    }

    /// Revert every selected cell to the original tune.
    pub fn revert_selected(&mut self) {
        let sites = self.selected_sites();
        if self.mode == Mode::Review {
            // Keep the tune's value in these cells.
            if let Some(table) = &self.table {
                for site in sites {
                    if let Some(cell) = table.cell(site) {
                        self.review
                            .edits
                            .insert([site[0], site[1]], cell.text.trim().to_owned());
                    }
                }
            }
            self.editing = None;
            return;
        }
        if let Some(id) = self.selected.clone()
            && let Some(draft) = self.drafts.get_mut(&id)
        {
            for site in sites {
                draft.remove(&site);
            }
            if draft.is_empty() {
                self.drafts.remove(&id);
            }
        }
        self.editing = None;
    }

    /// Review screen: drop the tuner's own values on the selected cells so
    /// they show what the log suggests again.
    pub fn review_back_to_suggested(&mut self) {
        for site in self.selected_sites() {
            self.review.edits.remove(&[site[0], site[1]]);
        }
        self.editing = None;
    }

    /// Stage what the Review screen shows: the selected cells only, or all.
    /// Returns how many cells were staged.
    pub fn apply_review(&mut self, selected_only: bool) -> usize {
        let Some(table) = self.reviewed_table() else {
            return 0;
        };
        let values = self.review.values(&table, self.plane, &|site| {
            !selected_only || self.is_selected(site)
        });
        let count = values.len();
        let came_from = std::mem::replace(&mut self.mode, Mode::Tune);
        let staged = self.stage_values(values);
        if !staged {
            self.mode = came_from;
            return 0;
        }
        count
    }

    pub fn selection_has_staged(&self) -> bool {
        self.selected_sites()
            .into_iter()
            .any(|site| self.staged(site).is_some())
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            drafts: self.drafts.clone(),
            io: self.io_drafts.clone(),
            table: self.selected.clone(),
            review: self.review.edits.clone(),
        }
    }

    /// Note any edit made since the last call as one undo step. Called once
    /// a frame, so each action is one step whatever made it.
    pub fn track_history(&mut self) {
        let now = self.snapshot();
        let last = &self.history.last;
        if now == *last {
            return;
        }
        // Moving to another table drops the Review screen's own values;
        // that is not an edit.
        let edited = now.drafts != last.drafts
            || now.io != last.io
            || (now.table == last.table && now.review != last.review);
        let before = std::mem::replace(&mut self.history.last, now);
        if edited {
            self.history.undo.push(before);
            self.history.redo.clear();
            if self.history.undo.len() > HISTORY_STEPS {
                self.history.undo.remove(0);
            }
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.history.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.history.redo.is_empty()
    }

    fn restore(&mut self, snapshot: Snapshot) {
        self.drafts = snapshot.drafts;
        self.io_drafts = snapshot.io;
        if snapshot.table == self.selected {
            self.review.edits = snapshot.review;
        }
        self.editing = None;
        self.error.clear();
        self.history.last = self.snapshot();
    }

    /// Take back the last edit.
    pub fn undo(&mut self) {
        self.track_history();
        if let Some(before) = self.history.undo.pop() {
            self.history.redo.push(self.snapshot());
            self.restore(before);
        }
    }

    /// Put back the edit that undo took away.
    pub fn redo(&mut self) {
        self.track_history();
        if let Some(after) = self.history.redo.pop() {
            self.history.undo.push(self.snapshot());
            self.restore(after);
        }
    }

    pub fn revert_all(&mut self) {
        self.drafts.clear();
        self.io_drafts.clear();
        self.editing = None;
    }

    pub fn staged_count(&self) -> usize {
        self.drafts.values().map(BTreeMap::len).sum::<usize>() + self.io_drafts.len()
    }

    /// Staged changes as `(table name, where, original, staged)`, with the
    /// place given by the table's own axis labels.
    pub fn changes(&self) -> Vec<(String, String, String, String)> {
        let Some(loaded) = &self.loaded else {
            return Vec::new();
        };
        let mut changes = Vec::new();
        for (id, draft) in &self.drafts {
            let name = loaded
                .tables
                .iter()
                .find(|table| &table.id == id)
                .map(|table| table.name.clone())
                .unwrap_or_default();
            let table = loaded.document.table(id).ok();
            for (site, value) in draft {
                let cell = table.as_ref().and_then(|table| table.cell(*site));
                let place = table
                    .as_ref()
                    .map(|table| place(table, *site))
                    .unwrap_or_default();
                let original = cell.map(|cell| cell.text.clone()).unwrap_or_default();
                changes.push((name.clone(), place, original, value.clone()));
            }
        }
        for function in loaded.io.iter().flat_map(|map| map.functions.iter()) {
            if let Some(assigned) = self.io_drafts.get(&function.id) {
                changes.push((
                    "Inputs and outputs".to_owned(),
                    function.name.clone(),
                    function.assigned.clone(),
                    assigned.clone(),
                ));
            }
        }
        changes
    }

    /// The inputs and outputs with staged assignment changes applied.
    pub fn io_map(&self) -> Option<ecuworkbench_core::ecu::IoMap> {
        let mut map = self.loaded.as_ref()?.io.clone()?;
        if self.io_drafts.is_empty() {
            return Some(map);
        }
        let pins = map.pins.clone();
        for function in &mut map.functions {
            let Some(assigned) = self.io_drafts.get(&function.id) else {
                continue;
            };
            // A hybrid digital input ("UDIG 3 Hybrid A") sits on the plain one's pin.
            let hybrid = assigned
                .strip_prefix("UDIG ")
                .and_then(|rest| rest.split(' ').next())
                .map(|number| format!("Universal Digital Input {number}"));
            function.pin = pins
                .iter()
                .find(|pin| pin.name == *assigned || Some(&pin.name) == hybrid.as_ref())
                .map(ecuworkbench_core::ecu::IoPin::label);
            function.in_use = assigned != "Not in Use";
            function.assigned = assigned.clone();
        }
        Some(map)
    }

    /// What a function may be assigned to, as its ECU's plugin lists it.
    pub fn io_choices(&self, function: &str) -> Vec<ecuworkbench_core::ecu::IoChoice> {
        self.loaded
            .as_ref()
            .map(|loaded| loaded.document.io_choices(function))
            .unwrap_or_default()
    }

    /// Stage a function's assignment. Choosing what the tune already has
    /// removes the staged change.
    pub fn set_io(&mut self, function: &str, assigned: &str) {
        let original = self
            .loaded
            .as_ref()
            .and_then(|loaded| loaded.io.as_ref())
            .and_then(|map| map.functions.iter().find(|known| known.id == function))
            .map(|known| known.assigned.clone());
        if original.as_deref() == Some(assigned) {
            self.io_drafts.remove(function);
        } else {
            self.io_drafts
                .insert(function.to_owned(), assigned.to_owned());
        }
    }

    pub fn export_format(&self) -> Option<(&'static str, &'static str, &'static str)> {
        let format = self.loaded.as_ref()?.document.export_formats();
        format
            .first()
            .map(|format| (format.key, format.label, format.extension))
    }

    /// Build the export and write it to a new file. An existing file is never
    /// replaced, and the original inputs are never written.
    pub fn export_to(&mut self, path: &Path) {
        self.error.clear();
        self.message.clear();
        let Some(loaded) = &self.loaded else {
            return;
        };
        let Some((format, _, _)) = self.export_format() else {
            self.error = "This ECU has no export.".into();
            return;
        };
        if self.inputs.iter().any(|input| input.path == path) {
            self.error = "Choose a new file name. The original files are never changed.".into();
            return;
        }
        let drafts: Vec<_> = self
            .drafts
            .iter()
            .map(|(table, changes)| TableDraft {
                table: table.clone(),
                changes: changes.clone(),
            })
            .collect();
        let output = match loaded.document.export_io(format, &drafts, &self.io_drafts) {
            Ok(output) => output,
            Err(error) => {
                self.error = error.message;
                return;
            }
        };
        match write_new(path, &output.bytes) {
            Ok(()) => {
                self.keep_version(path, &output.bytes, output.changed_cells);
                self.message = format!(
                    "Saved {} with {} changed cell(s). The staged changes are still shown against the original tune.",
                    file_name(path),
                    output.changed_cells
                );
            }
            Err(error) => self.error = format!("Could not save {}: {error}", path.display()),
        }
    }

    /// The ECU's one-table import file, when its plugin writes one:
    /// `(key, label, extension)`.
    pub fn table_file_format(&self) -> Option<(&'static str, &'static str, &'static str)> {
        self.loaded
            .as_ref()?
            .document
            .export_formats()
            .into_iter()
            .find(|format| ["table-csv", "txt"].contains(&format.key))
            .map(|format| (format.key, format.label, format.extension))
    }

    /// Write the reviewed table, with every reviewed change in it, as the
    /// ECU's own table import file.
    pub fn export_review_table(&mut self, path: &Path) {
        self.error.clear();
        let (Some(loaded), Some(table), Some(id)) = (&self.loaded, &self.table, &self.selected)
        else {
            return;
        };
        let Some((format, _, _)) = self.table_file_format() else {
            self.error = "This ECU has no table import file.".into();
            return;
        };
        if self.inputs.iter().any(|input| input.path == path) {
            self.error = "Choose a new file name. The original files are never changed.".into();
            return;
        }
        let draft = TableDraft {
            table: id.clone(),
            changes: self
                .review
                .values(table, self.plane, &|_| true)
                .into_iter()
                .collect(),
        };
        let output = match loaded.document.export(format, &[draft]) {
            Ok(output) => output,
            Err(error) => {
                self.error = error.message;
                return;
            }
        };
        match write_new(path, &output.bytes) {
            Ok(()) => {
                self.message = format!(
                    "Saved {} with {} changed cell(s).",
                    file_name(path),
                    output.changed_cells
                );
            }
            Err(error) => self.error = format!("Could not save {}: {error}", path.display()),
        }
    }

    pub fn toggle_favourite(&mut self, id: &TableId) {
        if !self.favourites.remove(id.as_str()) {
            self.favourites.insert(id.as_str().to_owned());
        }
        if let Some(path) = &self.favourites_file {
            let text: String = self.favourites.iter().map(|id| format!("{id}\n")).collect();
            let saved = path
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(path, text));
            if let Err(error) = saved {
                self.error = format!("Could not save favourites: {error}");
            }
        }
    }

    /// Tables matching the Find box, in plugin order.
    pub fn visible_tables(&self) -> Vec<&TableSummary> {
        let query = self.query.trim().to_lowercase();
        self.loaded
            .iter()
            .flat_map(|loaded| &loaded.tables)
            .filter(|table| self.show_settings || !table.single)
            .filter(|table| {
                query.is_empty()
                    || table.name.to_lowercase().contains(&query)
                    || table
                        .group
                        .iter()
                        .any(|part| part.to_lowercase().contains(&query))
            })
            .collect()
    }
}

/// Every file in a folder and the folders inside it, `deep` levels down.
fn files_under(folder: &Path, deep: usize) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let Ok(entries) = std::fs::read_dir(folder) else {
        return files;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if deep > 1 {
                files.extend(files_under(&path, deep - 1));
            }
        } else {
            files.push(path);
        }
    }
    files.sort();
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_packages_folder_is_searched_one_folder_down_and_no_further() {
        let directory = std::env::temp_dir().join(format!("unitune-shelf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(directory.join("gpr").join("old")).unwrap();
        for file in [
            "b.m1pkg-archive",
            "gpr/a.m1pkg-archive",
            "gpr/old/c.m1pkg-archive",
        ] {
            std::fs::write(directory.join(file), b"x").unwrap();
        }
        let found: Vec<String> = files_under(&directory, 2)
            .iter()
            .map(|file| file_name(file))
            .collect();
        assert_eq!(found, ["b.m1pkg-archive", "a.m1pkg-archive"]);
        let _ = std::fs::remove_dir_all(&directory);
    }

    const TXT: &str = "AxisChannel1: 384\nAxisBehaviour1: 1\nAxisValues1:\t0\t2000\n\nAxisChannel2: 385\nAxisBehaviour2: 1\nAxisValues2:\t-1\t1013\t2013\n\nTableUnits: 2\n\nCellValues:\n\n440\t441\t2000\n0\t1\t1250\n\n";

    fn scratch(name: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "ecuworkbench-app-test-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    fn loaded(name: &str) -> (PathBuf, App) {
        let directory = scratch(name);
        let tune = directory.join("SYNTHETIC-base.txt");
        std::fs::write(&tune, TXT).unwrap();
        let mut app = App::new(Some(directory.join("config")));
        app.open_tune(tune, Vec::new());
        assert_eq!(app.error, "");
        (directory, app)
    }

    #[test]
    fn an_open_log_is_played_back_on_a_table_at_its_cursor() {
        use ecuworkbench_core::ecu::{Axis, TableSummary};
        let axis = |role, name: &str, unit: &str, labels: [&str; 3]| Axis {
            role,
            name: name.into(),
            unit: unit.into(),
            labels: labels.map(str::to_owned).to_vec(),
            channel: None,
        };
        let mut table = Table {
            summary: TableSummary {
                single: false,
                id: TableId::new("fuel"),
                name: "Fuel".into(),
                group: Vec::new(),
                unit: "%".into(),
                edit: EditPolicy::Editable,
            },
            axes: vec![
                axis(AxisRole::X, "Engine Speed", "rpm", ["1000", "2000", "3000"]),
                axis(
                    AxisRole::Y,
                    "Inlet Manifold Pressure",
                    "kPa",
                    ["50", "100", "150"],
                ),
            ],
            cells: Vec::new(),
            notes: Vec::new(),
        };
        // Ten seconds climbing from 1,000 rpm and 50 kPa to 3,000 and 150.
        let climb = |from: f32, to: f32| -> Vec<f32> {
            (0..100)
                .map(|tenth| from + (to - from) * tenth as f32 / 100.0)
                .collect()
        };
        let mut app = App::new(None);
        app.log = Some(crate::logs::LogView::of_readings(
            "drive.log",
            0.1,
            vec![
                ("Coolant Temperature", "C", vec![80.0; 100]),
                ("Engine Speed", "RPM", climb(1000.0, 3000.0)),
                ("Inlet Manifold Pressure", "kPa", climb(50.0, 150.0)),
            ],
        ));
        assert_eq!(app.replay_channels(&table), [Some(1), Some(2)]);
        assert_eq!(
            app.table_point(&table),
            None,
            "nothing until a cursor is placed"
        );
        app.log.as_mut().unwrap().cursor = Some(5.0);
        let placed = app.table_point(&table).unwrap();
        assert!(placed.replay);
        let ((speed, across), (pressure, down)) =
            (placed.point.x.unwrap(), placed.point.y.unwrap());
        assert_eq!((speed, pressure), (2000.0, 100.0));
        assert!((across - 1.0).abs() < 1e-6 && (down - 1.0).abs() < 1e-6);
        // The tail is where it had been, oldest first, ending where it is.
        let (oldest, newest) = (placed.trail[0], *placed.trail.last().unwrap());
        assert!(
            (oldest.0 - 5.0).abs() < 1e-6 && oldest.1 < 0.01,
            "{oldest:?}"
        );
        assert_eq!(newest, (0.0, across, down));
        assert!(placed.trail.windows(2).all(|pair| pair[0].0 > pair[1].0));

        // It can be put away.
        app.replay.shown = false;
        assert_eq!(app.table_point(&table), None);
        app.replay.shown = true;

        // A table follows the cursor when it moves, not while it stands.
        assert!(app.replay.moved(Some(5.0)));
        assert!(!app.replay.moved(Some(5.0)));
        assert!(app.replay.moved(Some(5.1)));

        // Playing moves the cursor on, and stops at the end of the log.
        app.replay.toggle();
        assert!(app.advance_replay());
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert!(app.advance_replay());
        let moved = app.log.as_ref().unwrap().cursor.unwrap();
        assert!(moved > 5.0 && moved < 5.5, "{moved}");
        app.replay.speed = 1000.0;
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert!(!app.advance_replay());
        assert!(!app.replay.playing);
        assert_eq!(app.log.as_ref().unwrap().cursor, Some(10.0));

        // An axis in another unit, or with a placeholder for a name, is
        // not matched to a channel.
        table.summary.id = TableId::new("in psi");
        table.axes[1].unit = "psi".into();
        table.axes[0].name = "X".into();
        assert_eq!(app.replay_channels(&table), [None, None]);
        assert_eq!(app.table_point(&table), None);
    }

    #[test]
    fn a_file_picks_its_ecu_and_opens_on_the_tune_screen() {
        let (_, app) = loaded("open");
        assert_eq!(app.mode, Mode::Tune);
        let loaded = app.loaded.as_ref().unwrap();
        assert_eq!(loaded.identity.brand, "Haltech");
        assert_eq!(app.table.as_ref().unwrap().shape(), [2, 3, 1]);
        assert!(!loaded.capabilities.any_connected());
    }

    #[test]
    fn another_tune_is_compared_cell_by_cell_and_its_values_can_be_taken() {
        let (directory, mut app) = loaded("compare");
        let other = directory.join("SYNTHETIC-other.txt");
        std::fs::write(&other, TXT.replace("\t441\t", "\t500\t")).unwrap();
        app.open_reference(&other);
        assert_eq!(app.error, "");
        assert_eq!(app.mode, Mode::Compare);
        app.refresh_comparison();
        let comparison = app.comparison.clone().unwrap();
        assert_eq!(comparison.tables.len(), 1);
        assert_eq!(comparison.tables[0].changed, 1);
        assert_eq!(
            app.reference_table
                .as_ref()
                .unwrap()
                .cell([0, 1, 0])
                .unwrap()
                .text,
            "50.0"
        );
        // The open tune is untouched by loading the other one.
        assert_eq!(app.value([0, 1, 0]).as_deref(), Some("44.1"));

        assert_eq!(app.take_reference(false), 1);
        assert_eq!(app.staged([0, 1, 0]), Some("50.0"));
        app.refresh_comparison();
        let comparison = app.comparison.clone().unwrap();
        assert!(comparison.tables.is_empty(), "staged values are compared");
        assert_eq!(comparison.same, 1);

        app.open_reference(&directory.join("missing.txt"));
        assert_ne!(app.error, "");
    }

    #[test]
    fn files_inside_the_app_folder_are_remembered_wherever_the_folder_moves() {
        let directory = scratch("portable");
        let first = directory.join("stick");
        std::fs::create_dir_all(first.join("files")).unwrap();
        std::fs::write(first.join("files").join("car.dbc"), "").unwrap();
        let mut app = App::new(Some(first.join("settings")));
        app.set_dbc(first.join("files").join("car.dbc"));
        let written = std::fs::read_to_string(first.join("settings").join("dbc.txt")).unwrap();
        assert_eq!(PathBuf::from(written), Path::new("files").join("car.dbc"));

        let moved = directory.join("laptop");
        std::fs::rename(&first, &moved).unwrap();
        let again = App::new(Some(moved.join("settings")));
        assert_eq!(again.dbc, Some(moved.join("files").join("car.dbc")));

        let outside = directory.join("elsewhere.dbc");
        assert_eq!(stored(Some(&moved), &outside), outside.to_string_lossy());
    }

    #[test]
    fn a_table_goes_out_to_a_spreadsheet_file_and_comes_back() {
        let (_, mut app) = loaded("csv");
        app.select_cell([0, 1, 0]);
        app.stage_text("50");
        let file = app.table_csv().unwrap();
        let lines: Vec<&str> = file.lines().collect();
        assert!(lines[0].starts_with("unitune table,"));
        assert_eq!(lines.len(), 2 + app.table.as_ref().unwrap().shape()[1]);
        assert!(file.contains("50.0"), "staged values are written");

        // Edit it as a spreadsheet would and bring it back.
        app.revert_all();
        assert_eq!(app.import_table_csv(&file), Ok(1));
        assert_eq!(app.staged([0, 1, 0]), Some("50.0"));
        assert_eq!(app.import_table_csv(&file), Ok(0), "nothing left to change");

        let short: String = file.lines().take(2).collect::<Vec<_>>().join("\n");
        assert!(
            app.import_table_csv(&short)
                .unwrap_err()
                .contains("lines of values")
        );
        let other = file.replacen(lines[1], &lines[1].replace(',', ",9"), 1);
        assert_eq!(
            app.import_table_csv(&other).unwrap_err(),
            "The column headings are not this table's."
        );
        let wild = file.replace("50.0", "fast");
        assert!(app.import_table_csv(&wild).is_err(), "checked like typing");
        assert_eq!(
            app.staged([0, 1, 0]),
            Some("50.0"),
            "a refused file changes nothing"
        );
        assert_eq!(
            csv_fields("a,\"b, \"\"c\"\"\";d\te"),
            ["a", "b, \"c\"", "d", "e"]
        );
    }

    #[test]
    fn each_save_keeps_a_dated_copy_with_what_changed_and_a_note() {
        let (directory, mut app) = loaded("versions");
        assert!(app.saves.is_empty());
        app.select_cell([0, 1, 0]);
        app.stage_text("50");
        app.export_to(&directory.join("first.txt"));
        assert_eq!(app.error, "");
        app.select_cell([1, 0, 0]);
        app.stage_text("61");
        // A note written before saving goes with that save, and is then
        // cleared for the next.
        app.save_note = " richer at the top ".into();
        app.export_to(&directory.join("second.txt"));
        assert_eq!(app.saves.len(), 2);
        assert_eq!(app.saves[1].note, "richer at the top");
        assert_eq!(app.save_note, "");
        assert_eq!(app.session_report().versions[0].3, "richer at the top");
        let first = app.saves[0].clone();
        assert_eq!(first.cells, 1);
        assert_eq!(first.changed.len(), 1);
        assert_eq!(first.when.len(), 15);
        assert_eq!(
            std::fs::read(&first.file).unwrap(),
            std::fs::read(directory.join("first.txt")).unwrap()
        );
        assert_ne!(
            first.file, app.saves[1].file,
            "two saves in one minute stay apart"
        );
        app.set_save_note(0, "before the\tinjector change");

        // The list is there the next time the tune is opened.
        let tune = app.input("tune").unwrap().to_owned();
        let mut again = App::new(Some(directory.join("config")));
        again.open_tune(tune, Vec::new());
        assert_eq!(again.saves.len(), 2);
        assert_eq!(again.saves[0].note, "before the injector change");
        assert_eq!(again.saves[1].cells, 2);

        // A kept copy opens as the tune to compare with.
        again.open_reference(&first.file);
        assert_eq!(again.error, "");
        again.refresh_comparison();
        assert_eq!(again.comparison.as_ref().unwrap().tables[0].changed, 1);
    }

    #[test]
    fn undo_and_redo_step_through_edits_one_action_at_a_time() {
        let (_, mut app) = loaded("undo");
        app.track_history();
        assert!(!app.can_undo());
        app.select_cell([0, 1, 0]);
        app.stage_text("50");
        app.track_history();
        app.select_cell([0, 0, 0]);
        app.extend_to([1, 0, 0]);
        app.stage_text("60");
        app.track_history();
        assert_eq!(app.staged_count(), 3);

        app.undo();
        assert_eq!(app.staged_count(), 1, "the two-cell edit is one step");
        assert_eq!(app.staged([0, 1, 0]), Some("50.0"));
        app.undo();
        assert_eq!(app.staged_count(), 0);
        assert!(!app.can_undo());
        app.redo();
        app.redo();
        assert_eq!(app.staged_count(), 3);
        assert!(!app.can_redo());

        app.undo();
        app.revert_all();
        app.track_history();
        assert!(!app.can_redo(), "a new edit drops what could be redone");
        app.undo();
        assert_eq!(
            app.staged([0, 1, 0]),
            Some("50.0"),
            "revert all can be undone"
        );
    }

    #[test]
    fn staging_uses_the_plugin_value_and_export_never_replaces_a_file() {
        let (directory, mut app) = loaded("stage");
        app.select_cell([0, 1, 0]);
        assert_eq!(app.value([0, 1, 0]).as_deref(), Some("44.1"));
        app.stage_text("50.04");
        assert_eq!(app.error, "");
        assert_eq!(app.staged([0, 1, 0]), Some("50.0"));
        assert_eq!(app.staged_count(), 1);
        assert_eq!(app.changes()[0].1, "0 rpm  ·  0.0 kPa");
        assert_eq!(app.changes()[0].2, "44.1");

        app.stage_text("999");
        assert_ne!(app.error, "");
        assert_eq!(
            app.staged([0, 1, 0]),
            Some("50.0"),
            "a rejected value changes nothing"
        );

        let original = app.input("tune").unwrap().to_owned();
        app.export_to(&original);
        assert_ne!(app.error, "");
        assert_eq!(std::fs::read_to_string(&original).unwrap(), TXT);

        let output = directory.join("new.txt");
        app.export_to(&output);
        assert_eq!(app.error, "");
        assert_eq!(
            std::fs::read_to_string(&output).unwrap(),
            TXT.replace("\t441\t", "\t500\t")
        );
        app.export_to(&output);
        assert_ne!(app.error, "", "an existing file is not replaced");

        app.stage_text("44.1");
        assert_eq!(
            app.staged_count(),
            0,
            "setting the original value clears the change"
        );
    }

    #[test]
    fn a_dragged_rectangle_is_edited_together_or_not_at_all() {
        let (_, mut app) = loaded("drag");
        app.select_cell([1, 2, 0]);
        app.extend_to([0, 1, 0]);
        assert_eq!(app.selection(), Some(([0, 1], [1, 2])));
        assert_eq!(app.selected_sites().len(), 4);
        assert!(app.is_selected([0, 2, 0]) && !app.is_selected([0, 0, 0]));

        app.stage_text("999");
        assert_ne!(app.error, "");
        assert_eq!(app.staged_count(), 0, "a rejected value changes no cell");

        app.stage_text("60");
        assert_eq!(app.error, "");
        assert_eq!(app.staged_count(), 4);
        assert_eq!(app.staged([0, 1, 0]), Some("60.0"));
        assert!(app.selection_has_staged());

        app.select_cell([1, 2, 0]);
        app.revert_selected();
        assert_eq!(app.staged_count(), 3);
        app.extend_to([0, 1, 0]);
        app.revert_selected();
        assert_eq!(app.staged_count(), 0);

        app.select_cell([0, 0, 0]);
        app.move_by(-5, 9, false);
        assert_eq!(
            app.cell,
            Some([0, 2, 0]),
            "movement stops at the table edge"
        );
        app.move_by(1, -1, true);
        assert_eq!(app.selection(), Some(([0, 1], [1, 2])));
    }

    #[test]
    fn the_adjust_menu_steps_scales_interpolates_and_smooths() {
        let (_, mut app) = loaded("adjust");
        let number = |app: &App, site| app.value(site).unwrap().parse::<f64>().unwrap();
        app.select_cell([0, 1, 0]);
        assert_eq!(app.value([0, 1, 0]).as_deref(), Some("44.1"));
        let step = |up, pace| Adjust::Step { up, pace };
        app.adjust(step(true, Pace::Normal));
        assert_eq!(app.value([0, 1, 0]).as_deref(), Some("45.1"));
        app.adjust(step(true, Pace::Slow));
        assert_eq!(app.value([0, 1, 0]).as_deref(), Some("45.2"));
        app.adjust(step(false, Pace::Fast));
        assert_eq!(app.value([0, 1, 0]).as_deref(), Some("40.2"));
        app.adjust(Adjust::Scale {
            multiply: 1.5,
            add: -0.3,
        });
        assert_eq!(app.value([0, 1, 0]).as_deref(), Some("60.0"));

        // A column of three: the ends stay, the middle lands between them.
        app.select_cell([0, 0, 0]);
        app.stage_text("40");
        app.select_cell([0, 2, 0]);
        app.stage_text("50");
        app.extend_to([0, 0, 0]);
        app.adjust(Adjust::InterpolateDown);
        assert_eq!(app.error, "");
        assert_eq!(number(&app, [0, 0, 0]), 40.0);
        assert_eq!(number(&app, [0, 2, 0]), 50.0);
        let middle = number(&app, [0, 1, 0]);
        assert!(middle > 40.0 && middle < 50.0, "{middle}");

        // Smoothing one cell pulls it halfway to the average beside it.
        app.select_cell([0, 1, 0]);
        app.stage_text("70");
        let beside = (40.0 + 50.0 + number(&app, [1, 1, 0])) / 3.0;
        app.adjust(Adjust::Smooth);
        let expected = (70.0 + beside) / 2.0;
        assert!((number(&app, [0, 1, 0]) - expected).abs() <= 0.051);

        // A step that the ECU cannot hold changes nothing at all.
        app.select_cell([0, 0, 0]);
        app.extend_to([1, 2, 0]);
        let before = app.drafts.clone();
        app.adjust(Adjust::Scale {
            multiply: 1000.0,
            add: 0.0,
        });
        assert_ne!(app.error, "");
        assert_eq!(app.drafts, before);
    }

    #[test]
    fn a_review_can_be_edited_then_sent_to_the_tune_or_exported() {
        use ecuworkbench_core::log::can::{CanDocument, DbcDocument};
        let (directory, mut app) = loaded("review");
        let table = app.table.clone().unwrap();
        let down = crate::review::axis_values(&table, AxisRole::Y).unwrap();
        // Three seconds in the first speed column on the middle load row, 10% lean.
        let dbc = DbcDocument::from_bytes(
            b"BO_ 1600 General: 8 ECU\n SG_ Engine_Speed : 7|16@0+ (1,0) [0|0] \"rpm\" X\n SG_ Manifold_Pressure : 23|16@0+ (0.1,0) [0|0] \"kPa\" X\n SG_ Exhaust_Lambda : 39|8@0+ (0.01,0) [0|0] \"LA\" X\n\n",
        )
        .unwrap();
        let pressure = (down[1] * 10.0).round() as u16;
        let text: String = (0..30)
            .map(|tenth| {
                format!(
                    "({}.{}00000) can0 640#0000{pressure:04X}6E000000\n",
                    100 + tenth / 10,
                    tenth % 10
                )
            })
            .collect();
        let can =
            CanDocument::from_bytes_with(text.as_bytes(), "drive.log", false, &|| false).unwrap();
        let mut log = crate::logs::LogView::from_can(&can, &dbc, "drive.log".into()).unwrap();
        app.review.guess(&log, &table);
        app.review.refresh(&mut log, &table);
        app.log = Some(log);
        let site = [0, 1, 0];
        let old: f64 = table.cell(site).unwrap().text.parse().unwrap();
        let suggested = app.review.suggestion(&table, site).expect("a lean cell");
        assert!(
            (suggested.change_percent - 10.0).abs() < 1e-3,
            "{suggested:?}"
        );
        assert_eq!(app.review.values(&table, 0, &|_| true).len(), 1);

        // On the Review screen a typed value is the tuner's own figure.
        app.mode = Mode::Review;
        app.select_cell(site);
        assert_eq!(app.value(site), Some(suggested.text.clone()));
        let mine = format!("{:.1}", old * 1.05);
        app.stage_text(&mine);
        assert_eq!(app.error, "");
        assert_eq!(app.staged_count(), 0, "nothing reaches the tune yet");
        assert_eq!(app.value(site), Some(mine.clone()));
        app.adjust(Adjust::Step {
            up: true,
            pace: Pace::Slow,
        });
        let nudged = format!("{:.1}", old * 1.05 + 0.1);
        assert_eq!(app.value(site), Some(nudged.clone()));
        app.review_back_to_suggested();
        assert_eq!(app.value(site), Some(suggested.text.clone()));
        app.revert_selected();
        assert_eq!(
            app.review.suggestion(&table, site),
            None,
            "Delete keeps the tune"
        );
        app.stage_text(&nudged);

        let csv = directory.join("reviewed.txt");
        app.export_review_table(&csv);
        assert_eq!(app.error, "");
        assert!(
            std::fs::read_to_string(&csv)
                .unwrap()
                .starts_with("AxisChannel1")
        );

        assert_eq!(app.apply_review(false), 1);
        assert_eq!(app.mode, Mode::Tune);
        assert_eq!(app.staged(site), Some(nudged.as_str()));
    }

    #[test]
    fn a_tunerstudio_project_opens_from_its_tune_alone() {
        let directory = scratch("tunerstudio");
        let settings = directory.join("projectCfg");
        std::fs::create_dir_all(&settings).unwrap();
        let tune = directory.join("CurrentTune.msq");
        std::fs::write(
            &tune,
            "<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?>\n<msq xmlns=\"http://www.msefi.com/:msq\">\n<versionInfo fileFormat=\"5.0\" firmwareInfo=\"MS3+1.5.2\" nPages=\"1\" signature=\"MS3 Format 0566.05 \"/>\n<page number=\"0\">\n<constant digits=\"2\" name=\"reqFuel\" units=\"ms\">11.7</constant>\n</page>\n</msq>\n",
        )
        .unwrap();
        std::fs::write(
            settings.join("mainController.ini"),
            "[MegaTune]\n signature = \"MS3 Format 0566.05 \"\n[Constants]\n reqFuel = scalar, U16, 0, \"ms\", 0.001, 0, 0, 65.0, 2\n",
        )
        .unwrap();
        std::fs::write(settings.join("custom.ini"), "; the user's own additions\n").unwrap();
        let mut app = App::new(Some(directory.join("config")));
        app.open_tune(tune, Vec::new());
        assert_eq!(app.error, "");
        let loaded = app.loaded.as_ref().unwrap();
        assert_eq!(loaded.identity.brand, "MegaSquirt");
        assert_eq!(loaded.tables.len(), 1);
        assert!(loaded.tables[0].single && loaded.tables[0].edit.is_editable());
        app.select_table(loaded.tables[0].id.clone());
        app.select_cell([0, 0, 0]);
        app.stage_text("12.5");
        assert_eq!(app.error, "");
        assert_eq!(app.staged([0, 0, 0]), Some("12.50"));
    }

    #[test]
    fn leaving_the_knock_review_puts_back_the_table_it_replaced() {
        let directory = scratch("knock-table");
        let settings = directory.join("projectCfg");
        std::fs::create_dir_all(&settings).unwrap();
        let tune = directory.join("CurrentTune.msq");
        let grid = |name: &str, unit: &str| {
            format!(
                "<constant cols=\"2\" digits=\"1\" name=\"{name}\" rows=\"2\" units=\"{unit}\">\n 10.0 11.0 \n 12.0 13.0 \n</constant>\n"
            )
        };
        let bins = |name: &str, unit: &str| {
            format!(
                "<constant cols=\"1\" digits=\"0\" name=\"{name}\" rows=\"2\" units=\"{unit}\">\n 10.0 \n 20.0 \n</constant>\n"
            )
        };
        std::fs::write(
            &tune,
            format!(
                "<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?>\n<msq xmlns=\"http://www.msefi.com/:msq\">\n<versionInfo fileFormat=\"5.0\" firmwareInfo=\"MS3\" nPages=\"1\" signature=\"MS3 Format 0566.05 \"/>\n<page number=\"0\">\n{}{}{}{}{}</page>\n</msq>\n",
                grid("veTable1", "%"),
                grid("advanceTable1", "deg"),
                grid("boostTable1", "kPa"),
                bins("frpm", "RPM"),
                bins("fmap", "kPa"),
            ),
        )
        .unwrap();
        std::fs::write(
            settings.join("mainController.ini"),
            "[MegaTune]\n signature = \"MS3 Format 0566.05 \"\n[Constants]\n page = 1\n veTable1 = array, U08, 0, [2x2], \"%\", 1, 0, 0, 255, 1\n advanceTable1 = array, U08, 4, [2x2], \"deg\", 1, 0, 0, 90, 1\n boostTable1 = array, U08, 8, [2x2], \"kPa\", 1, 0, 0, 255, 1\n frpm = array, U08, 12, [2], \"RPM\", 1, 0, 0, 255, 0\n fmap = array, U08, 14, [2], \"kPa\", 1, 0, 0, 255, 0\n[TableEditor]\n table = veTable1Tbl, veTable1Map, \"Fuel VE Table 1\", 1\n xBins = frpm, rpm\n yBins = fmap, fuelload\n zBins = veTable1\n table = sparkTbl, sparkMap, \"Ignition Table 1\", 1\n xBins = frpm, rpm\n yBins = fmap, ignload\n zBins = advanceTable1\n table = boostTbl, boostMap, \"Boost Target\", 1\n xBins = frpm, rpm\n yBins = fmap, fuelload\n zBins = boostTable1\n",
        )
        .unwrap();
        let mut app = App::new(Some(directory.join("config")));
        app.open_tune(tune, Vec::new());
        assert_eq!(app.error, "");
        let named = |app: &App, wanted: &str| {
            app.loaded
                .as_ref()
                .unwrap()
                .tables
                .iter()
                .find(|table| table.name.contains(wanted))
                .unwrap_or_else(|| panic!("no table named {wanted}"))
                .id
                .clone()
        };
        let (fuel, timing, boost) = (
            named(&app, "Fuel VE"),
            named(&app, "Ignition Table"),
            named(&app, "Boost Target"),
        );
        // To the knock review and back: the fuel table returns.
        app.select_table(fuel.clone());
        app.pick_timing_table();
        assert_eq!(app.selected, Some(timing.clone()));
        app.back_from_timing_table();
        assert_eq!(app.selected, Some(fuel.clone()));
        // A table the tuner chose while there is left alone.
        app.pick_timing_table();
        app.select_table(boost.clone());
        app.back_from_timing_table();
        assert_eq!(app.selected, Some(boost));
        // Already on a timing table: nothing was replaced, nothing returns.
        app.select_table(timing.clone());
        app.pick_timing_table();
        app.back_from_timing_table();
        assert_eq!(app.selected, Some(timing));
    }

    #[test]
    fn a_needed_extra_file_is_found_beside_the_tune_or_from_last_time() {
        // MS3 needs its ini as well as the tune. These are not real MS3
        // files, so nothing loads; the search itself is what is checked.
        let directory = scratch("companions");
        let tune = directory.join("car.msq");
        std::fs::write(&tune, "<msq></msq>").unwrap();
        let mut app = App::new(Some(directory.join("config")));
        app.adapter_id = Some(ecuworkbench_core::ecu::megasquirt::ID);
        app.inputs.push(ChosenInput {
            key: "tune",
            path: tune.clone(),
        });
        assert!(app.find_companions().is_empty(), "nothing beside the tune");
        // A file that does not open the tune is not kept.
        std::fs::write(directory.join("ms3.ini"), "not a definition").unwrap();
        assert!(app.find_companions().is_empty());
        assert_eq!(app.inputs.len(), 1, "a file that does not work is dropped");

        // What was used last time is remembered across runs.
        app.inputs.push(ChosenInput {
            key: "definition",
            path: directory.join("ms3.ini"),
        });
        app.remember_companions();
        let again = App::new(Some(directory.join("config")));
        assert_eq!(again.companions.len(), 1);
        assert!(
            again
                .companions
                .values()
                .all(|path| path.ends_with("ms3.ini"))
        );
    }

    #[test]
    fn a_failed_load_keeps_the_current_session_and_favourites_persist() {
        let (directory, mut app) = loaded("keep");
        let bad = directory.join("bad.txt");
        std::fs::write(&bad, "AxisChannel1: 384\nnot a table").unwrap();
        app.set_input("tune", bad);
        app.load();
        assert_ne!(app.error, "");
        assert!(app.loaded.is_some());

        let id = app.selected.clone().unwrap();
        app.toggle_favourite(&id);
        let again = App::new(Some(directory.join("config")));
        assert!(again.favourites.contains(id.as_str()));
    }

    #[test]
    fn an_unrecognised_file_does_not_guess_an_ecu() {
        let directory = scratch("unknown");
        let file = directory.join("notes.bin");
        std::fs::write(&file, [1u8, 2, 3]).unwrap();
        let mut app = App::new(None);
        app.open_tune(file, Vec::new());
        assert_ne!(app.error, "");
        assert!(app.loaded.is_none());
        assert_eq!(app.adapter_id, None);
    }
}
