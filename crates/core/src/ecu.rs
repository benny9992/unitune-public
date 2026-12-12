//! Shared ECU plugin interface.
//!
//! Every supported ECU is one [`EcuAdapter`]. The desktop asks an adapter the
//! same questions whatever the brand: which files it needs, whether a file is
//! its own, which tables a loaded tune has, what may be edited and how the
//! result is exported. Brand rules stay inside the adapter; screens read the
//! answers and never branch on a brand name.
//!
//! An adapter has three independent parts:
//!
//! * **Files** ([`EcuAdapter::open`] and [`TuneDocument`]): offline tunes.
//! * **Live data** ([`LiveData`]): streaming channels from a connected ECU.
//! * **ECU read and write** ([`DeviceLink`]): transferring a tune.
//!
//! Only the files part is implemented by any adapter. The connected parts are
//! declared so adapters and screens have one place to grow into; their method
//! sets are provisional until the first connected ECU is built. No code in
//! this module opens a connection.
//!
//! Values are exact text. An adapter owns its native encoding, quantisation
//! and validation, and the shared model never converts through floating point.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

pub mod haltech_txt;
pub mod live;
pub mod local_names;
pub(crate) mod m1_hardware;
pub mod megasquirt;
pub mod motec_m1;
pub mod ms3;
pub mod ts;
pub mod xcp;

/// Stored table coordinate `[x, y, z]`, in the adapter's native orientation.
pub type Site = [u64; 3];

/// Reason shown for connected features that no adapter provides yet.
pub const NOT_BUILT: &str = "Not built yet. This app works from files only.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EcuErrorKind {
    /// The supplied files do not belong to this adapter or profile.
    NotSupported,
    /// A required input is missing, duplicated or unknown.
    Inputs,
    /// A table, site, value or export request is invalid.
    Invalid,
    /// The operation exists but is not available for this document.
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EcuError {
    pub kind: EcuErrorKind,
    pub message: String,
}

impl EcuError {
    pub fn new(kind: EcuErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
    pub fn not_supported(message: impl Into<String>) -> Self {
        Self::new(EcuErrorKind::NotSupported, message)
    }
    pub fn inputs(message: impl Into<String>) -> Self {
        Self::new(EcuErrorKind::Inputs, message)
    }
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(EcuErrorKind::Invalid, message)
    }
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(EcuErrorKind::Unavailable, message)
    }
}

impl fmt::Display for EcuError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.message.fmt(f)
    }
}

impl std::error::Error for EcuError {}

pub type EcuResult<T> = Result<T, EcuError>;

/// Whether a feature can be used, with the reason when it cannot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Availability {
    Available,
    Unavailable(String),
}

impl Availability {
    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self::Unavailable(reason.into())
    }
    pub fn is_available(&self) -> bool {
        matches!(self, Self::Available)
    }
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Available => None,
            Self::Unavailable(reason) => Some(reason),
        }
    }
}

/// What one loaded tune supports. Screens show or hide controls from this.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capabilities {
    pub edit_tables: Availability,
    pub log_corrections: Availability,
    pub export: Availability,
    pub live_data: Availability,
    pub read_from_ecu: Availability,
    pub write_to_ecu: Availability,
}

impl Capabilities {
    /// Capabilities of a files-only adapter. Every connected feature is
    /// unavailable with [`NOT_BUILT`].
    pub fn files_only(
        edit_tables: Availability,
        log_corrections: Availability,
        export: Availability,
    ) -> Self {
        Self {
            edit_tables,
            log_corrections,
            export,
            live_data: Availability::unavailable(NOT_BUILT),
            read_from_ecu: Availability::unavailable(NOT_BUILT),
            write_to_ecu: Availability::unavailable(NOT_BUILT),
        }
    }
    /// True when any feature needs an ECU connection.
    pub fn any_connected(&self) -> bool {
        self.live_data.is_available()
            || self.read_from_ecu.is_available()
            || self.write_to_ecu.is_available()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdapterDescriptor {
    /// Stable identifier, unique in a registry. Never shown as the only label.
    pub id: &'static str,
    pub brand: &'static str,
    /// The exact supported product, firmware or layout.
    pub profile: &'static str,
}

/// One file the adapter can take, shown as a row on the ECU setup screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputSlot {
    pub key: &'static str,
    pub label: &'static str,
    pub required: bool,
    pub hint: &'static str,
    /// Lower-case extensions without the dot. A suggestion for file pickers
    /// only; the adapter still validates the content.
    pub extensions: &'static [&'static str],
}

/// The input that carries values read out of an ECU. An application must
/// never choose a file for it by itself: opening a tune would then show
/// what an ECU once held in place of what the file holds.
pub const FROM_ECU_INPUT: &str = "memory";

/// Values read out of an ECU by [`TuneDocument::live_fetch`].
pub struct Fetched {
    /// The input these bytes are given as when the tune is opened again
    /// with them, and the ending of the file they are kept in.
    pub input: &'static str,
    pub ending: &'static str,
    pub bytes: Vec<u8>,
    /// What to tell the tuner: how much was read and how it differs from
    /// the tune that was open.
    pub remark: String,
    /// After [`TuneDocument::live_send`]: what the ECU held before, to
    /// give to [`TuneDocument::live_put_back`]. None otherwise.
    pub earlier: Option<Vec<u8>>,
    /// How many values differ from the tune that was open.
    pub differing: usize,
}

/// One value to change in a running ECU: where it sits, the four bytes
/// the ECU should hold there now, and the four to put there.
pub type Place = (u32, [u8; 4], [u8; 4]);

/// A change to a running ECU, worked out by [`TuneDocument::live_change`]
/// and not yet made: the values to write, and what the ECU will hold
/// once they are in, to open then.
pub struct Change {
    pub places: Vec<Place>,
    pub then: Fetched,
}

/// What to hand a running ECU so that it keeps, through the ignition
/// going off, the values it holds now: worked out by
/// [`TuneDocument::live_keep`] and not yet sent.
pub struct Keep {
    /// The file to hand the ECU before it is asked to store, where the
    /// open tune holds one. The ECU's own, read from it first, is used
    /// in its place when the ECU gives it.
    pub file: Option<Vec<u8>>,
    /// The serial number of the ECU that file was saved for, where it
    /// says.
    pub serial: Option<u32>,
}

/// What came of a save. The two counts are the ECU's status before and
/// after, kept for the notes only: what they count is not understood
/// (a real M130 read 3 either side of a save that held).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Kept {
    pub before: Option<u32>,
    pub after: Option<u32>,
    /// The file handed over was the ECU's own, read from it first.
    pub its_own_file: bool,
}

/// Files an application keeps for reading an ECU whose own tune is not at
/// hand: each can say what an ECU's values are. They are read only when
/// asked for, by their place in `names`.
pub struct Shelf<'a> {
    pub names: &'a [String],
    pub read: &'a dyn Fn(usize) -> Option<Vec<u8>>,
}

/// Bytes of one chosen input. The caller keeps custody of the original file.
#[derive(Debug, Clone, Copy)]
pub struct SourceBytes<'a> {
    pub key: &'a str,
    pub file_name: &'a str,
    pub bytes: &'a [u8],
}

/// Result of looking at a file name and the first bytes of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Detection {
    No,
    /// Could be this adapter's file; only a full open can tell.
    Possible,
    /// The start of the file carries this adapter's exact signature.
    Match,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TableId(String);

impl TableId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TableId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditPolicy {
    ReadOnly {
        reason: String,
    },
    /// Editable in the same way on every ECU. A plugin states only whether
    /// it can write a table back; how the tuner edits is the app's business.
    Editable,
}

impl EditPolicy {
    pub fn is_editable(&self) -> bool {
        matches!(self, Self::Editable)
    }
}

/// One entry in the navigation tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableSummary {
    pub id: TableId,
    pub name: String,
    /// Tree path above the table, outermost first, such as `["Fuel"]`.
    pub group: Vec<String>,
    pub unit: String,
    pub edit: EditPolicy,
    /// One value on its own, such as a limit or a mode, not a grid.
    pub single: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AxisRole {
    X,
    Y,
    Z,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Axis {
    pub role: AxisRole,
    pub name: String,
    pub unit: String,
    /// One exact engineering label per stored index.
    pub labels: Vec<String>,
    /// The live channel this axis is read from, by the name the live
    /// connection gives it, when the ECU's own files say which it is.
    pub channel: Option<String>,
}

/// The stored value behind a cell's text, when the adapter exposes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeValue {
    Integer(i64),
    F32Bits(u32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    pub site: Site,
    /// Exact engineering value as the adapter displays it.
    pub text: String,
    pub native: Option<NativeValue>,
    pub editable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    pub summary: TableSummary,
    pub axes: Vec<Axis>,
    pub cells: Vec<Cell>,
    /// Adapter facts a screen may show beside the table, as `(key, value)`.
    pub notes: Vec<(String, String)>,
}

impl Table {
    /// Stored extent `[x, y, z]`. A missing axis counts as one position.
    pub fn shape(&self) -> [usize; 3] {
        let mut shape = [1; 3];
        for axis in &self.axes {
            shape[axis.role as usize] = axis.labels.len();
        }
        shape
    }

    pub fn cell(&self, site: Site) -> Option<&Cell> {
        self.cells.iter().find(|cell| cell.site == site)
    }

    /// Check the table is a complete grid: one axis per role at most, no empty
    /// axis, and exactly one cell at every site. A table with no editable
    /// policy may not mark cells editable.
    pub fn validate(&self) -> EcuResult<()> {
        let mut roles = BTreeSet::new();
        for axis in &self.axes {
            if !roles.insert(axis.role) {
                return Err(EcuError::invalid(format!(
                    "Table {} declares an axis twice.",
                    self.summary.id
                )));
            }
            if axis.labels.is_empty() {
                return Err(EcuError::invalid(format!(
                    "Table {} has an empty axis.",
                    self.summary.id
                )));
            }
        }
        let shape = self.shape();
        let expected = shape
            .iter()
            .try_fold(1usize, |total, extent| total.checked_mul(*extent))
            .ok_or_else(|| EcuError::invalid("Table is too large."))?;
        let mut seen = BTreeSet::new();
        for cell in &self.cells {
            let inside =
                cell.site.iter().zip(shape).all(|(index, extent)| {
                    usize::try_from(*index).is_ok_and(|index| index < extent)
                });
            if !inside || !seen.insert(cell.site) {
                return Err(EcuError::invalid(format!(
                    "Table {} has a cell outside its axes or a repeated cell.",
                    self.summary.id
                )));
            }
            if cell.editable && !self.summary.edit.is_editable() {
                return Err(EcuError::invalid(format!(
                    "Table {} is read-only but has an editable cell.",
                    self.summary.id
                )));
            }
        }
        if seen.len() != expected {
            return Err(EcuError::invalid(format!(
                "Table {} does not have a cell at every site.",
                self.summary.id
            )));
        }
        Ok(())
    }
}

/// Staged values for one table: site to exact engineering text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableDraft {
    pub table: TableId,
    pub changes: BTreeMap<Site, String>,
}

/// What an axis can take, when the plugin can write new points to it: how
/// many points, and the lowest and highest value, in the unit it is shown.
#[derive(Debug, Clone, PartialEq)]
pub struct AxisRoom {
    /// The most points the axis can hold, and the fewest. They are the
    /// same where a table's size is fixed and points can only be moved.
    pub capacity: usize,
    pub fewest: usize,
    pub minimum: Option<f64>,
    pub maximum: Option<f64>,
}

/// A table given new axis points. The app works the table's values out
/// again for the new points; the plugin writes both.
#[derive(Debug, Clone, PartialEq)]
pub struct Reshape {
    pub table: TableId,
    /// For X, Y and Z: the new points as shown, in order, for each axis
    /// that changes.
    pub axes: [Option<Vec<String>>; 3],
    /// Every value of the table at its new size, as shown.
    pub body: BTreeMap<Site, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportFormat {
    pub key: &'static str,
    pub label: &'static str,
    pub extension: &'static str,
}

/// Bytes for a new file. Publishing them is the caller's reviewed step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportOutput {
    pub format: &'static str,
    pub bytes: Vec<u8>,
    /// Cells whose stored value differs from the source.
    pub changed_cells: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentIdentity {
    pub adapter: &'static str,
    pub brand: String,
    /// Model, firmware or layout of this exact tune, for the status line.
    pub profile: String,
    pub source_sha256: String,
}

/// A recording read as a log.
pub struct Recording {
    pub capture: live::Capture,
    /// A line about what was found.
    pub remark: String,
    /// Said when the result should not be trusted, and why.
    pub warning: Option<String>,
}

/// Reads a recording as a log.
pub type ReadRecording = Box<dyn Fn(&mut dyn std::io::Read, &str) -> EcuResult<Recording> + Send>;

/// What a plugin offers for turning a recording into a log.
pub struct RecordingReader {
    /// File name endings it reads, without the dot.
    pub endings: Vec<&'static str>,
    pub read: ReadRecording,
}

/// One loaded tune. Immutable: edits are passed in as drafts and exports
/// return new bytes.
pub trait TuneDocument: Send + Sync {
    fn identity(&self) -> DocumentIdentity;
    fn capabilities(&self) -> Capabilities;
    fn tables(&self) -> Vec<TableSummary>;
    fn table(&self, id: &TableId) -> EcuResult<Table>;
    /// Validate one proposed value and return it in the adapter's exact
    /// stored form, such as rounded to the native step.
    fn normalize(&self, id: &TableId, site: Site, input: &str) -> EcuResult<String>;
    /// The named choices a single-value setting takes, when it is one of a
    /// list and not a number. Empty otherwise.
    fn choices(&self, _id: &TableId) -> Vec<String> {
        Vec::new()
    }
    fn export_formats(&self) -> Vec<ExportFormat>;
    /// Build a new file from the source and the drafts. Every draft is
    /// validated before any output exists; an error changes nothing.
    fn export(&self, format: &str, drafts: &[TableDraft]) -> EcuResult<ExportOutput>;
    /// The sample-rate ceilings a live connection can be asked for. Empty
    /// when this tune cannot be watched live.
    fn live_rates(&self) -> Vec<f64> {
        Vec::new()
    }
    /// Connect to the ECU and start its live data. `notes` receives the
    /// conversation with the ECU, whether or not it worked.
    fn live_connect(
        &self,
        _options: &live::LiveOptions,
        _notes: &mut Vec<String>,
    ) -> EcuResult<Box<dyn live::LiveLink>> {
        Err(EcuError::not_supported(
            "This ECU's plugin cannot show live data yet.",
        ))
    }
    /// A reader for recordings this tune's plugin can translate into a
    /// log, such as a network capture of the vendor's software talking to
    /// the ECU. It can be handed to another thread. `None` when the plugin
    /// reads none, or this tune lacks what the translation needs.
    fn recording_reader(&self) -> Option<RecordingReader> {
        None
    }
    /// Whether the values this tune holds can be read out of an ECU that
    /// runs the same firmware, with [`Self::live_fetch`].
    fn can_fetch(&self) -> bool {
        false
    }

    /// Whether staged values of this table can be written to a running
    /// ECU with [`Self::live_send`].
    fn can_send(&self, _table: &TableId) -> bool {
        false
    }

    /// Work out what [`Self::live_send`] would write, or with `earlier`
    /// what [`Self::live_put_back`] would, without touching the ECU. A
    /// connection that is already streaming can then make the change
    /// itself with [`live::LiveLink::change`], so the stream and a
    /// recording carry on through it.
    ///
    /// `holds` is what the ECU holds now when that is no longer the open
    /// tune's own values: the bytes of an earlier change's
    /// [`Fetched::bytes`]. The change is worked out from those.
    fn live_change(
        &self,
        _drafts: &[TableDraft],
        _earlier: Option<&[u8]>,
        _holds: Option<&[u8]>,
    ) -> EcuResult<Change> {
        Err(EcuError::not_supported(
            "This kind of tune cannot be written to an ECU yet.",
        ))
    }

    /// What a running ECU has to be handed to save what it holds now in
    /// its permanent memory; a running connection then does it with
    /// [`live::LiveLink::keep`]. Nothing is sent by this.
    fn live_keep(&self) -> EcuResult<Keep> {
        Err(EcuError::not_supported(
            "This kind of tune cannot be saved in a running ECU yet.",
        ))
    }

    /// The stretch of the ECU's memory that holds what [`Self::live_send`]
    /// can change: where it starts and how many bytes. A running
    /// connection reads it with [`live::LiveLink::holds`], and
    /// [`Self::live_seen`] makes of it what to open. Nothing in the ECU
    /// is changed.
    fn live_look(&self) -> EcuResult<(u32, usize)> {
        Err(EcuError::not_supported(
            "This kind of tune cannot be read from a running ECU yet.",
        ))
    }

    /// What the ECU holds, given the bytes read from the stretch
    /// [`Self::live_look`] named: this tune's values with those laid
    /// over them, to open in its place.
    fn live_seen(&self, _bytes: &[u8]) -> EcuResult<Fetched> {
        Err(EcuError::not_supported(
            "This kind of tune cannot be read from a running ECU yet.",
        ))
    }

    /// Write staged values to the running ECU. **This changes the ECU.**
    /// Every value is read before, to see the ECU holds what this tune
    /// says, and read back after. Nothing is saved in the ECU's permanent
    /// memory. Gives what the ECU now holds, to open in place of this
    /// tune's values, with what it held before in `earlier`.
    fn live_send(
        &self,
        _address: &str,
        _drafts: &[TableDraft],
        _notes: &mut Vec<String>,
    ) -> EcuResult<Fetched> {
        Err(EcuError::not_supported(
            "This kind of tune cannot be written to an ECU yet.",
        ))
    }

    /// Put back what [`Self::live_send`] changed: write the values
    /// `earlier` holds where this tune's differ, checked the same way.
    fn live_put_back(
        &self,
        _address: &str,
        _earlier: &[u8],
        _notes: &mut Vec<String>,
    ) -> EcuResult<Fetched> {
        Err(EcuError::not_supported(
            "This kind of tune cannot be written to an ECU yet.",
        ))
    }

    /// Read the values an ECU holds now, to open in place of this tune's
    /// own. Nothing in the ECU is changed. `notes` gets the conversation
    /// with the ECU, for when it goes wrong.
    fn live_fetch(&self, _address: &str, _notes: &mut Vec<String>) -> EcuResult<Fetched> {
        Err(EcuError::not_supported(
            "This kind of tune cannot be read from an ECU yet.",
        ))
    }

    /// Look for this kind of ECU on the cables plugged into this
    /// computer, for up to `wait`. Each one found is the name it gives
    /// itself and the address to connect to. Empty when none answers or
    /// the plugin cannot look.
    fn live_find(&self, _wait: std::time::Duration) -> Vec<(String, String)> {
        Vec::new()
    }
    /// Start a stand-in ECU on this computer that sends made-up data, for
    /// trying the live screens with no car. Returns its address and a
    /// handle that stops it when dropped.
    fn live_pretend(&self) -> EcuResult<(String, Box<dyn Send>)> {
        Err(EcuError::not_supported(
            "This ECU's plugin has no stand-in ECU.",
        ))
    }
    /// The ECU's inputs and outputs, for adapters that can read them.
    fn io(&self) -> Option<IoMap> {
        None
    }
    /// What a function may be assigned to, first the choice that unassigns
    /// it. Empty when the adapter cannot say.
    fn io_choices(&self, _function: &str) -> Vec<IoChoice> {
        Vec::new()
    }
    /// What one axis of a table can take, when its points can be changed.
    /// `None` when this plugin cannot write that axis.
    fn axis_room(&self, _id: &TableId, _role: AxisRole) -> Option<AxisRoom> {
        None
    }
    /// As [`Self::export`], with one table given new axis points and the
    /// values that go with them. Drafts for that table are left out: the
    /// reshape carries every one of its values.
    fn export_reshaped(
        &self,
        _format: &str,
        _drafts: &[TableDraft],
        _reshape: &Reshape,
    ) -> EcuResult<ExportOutput> {
        Err(EcuError::not_supported(
            "This ECU's plugin cannot change a table's axis points yet.",
        ))
    }
    /// As [`Self::export`], with changed assignments by function identity.
    fn export_io(
        &self,
        format: &str,
        drafts: &[TableDraft],
        io: &BTreeMap<String, String>,
    ) -> EcuResult<ExportOutput> {
        if io.is_empty() {
            self.export(format, drafts)
        } else {
            Err(EcuError::not_supported(
                "This ECU's plugin cannot save changed inputs and outputs yet.",
            ))
        }
    }
}

/// Whether a function reads a signal or drives one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum IoDirection {
    Input,
    Output,
    Unknown,
}

/// What a pin on the ECU's connector is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinKind {
    Input,
    Output,
    /// Power, grounds and communications: never assignable.
    Fixed,
}

/// One pin of the ECU, fixed by its hardware.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IoPin {
    /// Connector name, such as `A`.
    pub connector: String,
    /// Position in the connector: a number, or a letter on round connectors.
    pub position: String,
    /// The ECU's short code, such as `OUT_HB3`.
    pub code: String,
    /// The name the tune stores, such as `Half Bridge Output 3`.
    pub name: String,
    pub kind: PinKind,
}

impl IoPin {
    /// `A31`
    pub fn label(&self) -> String {
        format!("{}{}", self.connector, self.position)
    }
}

/// One thing the ECU can read or drive, and where the tune has put it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IoFunction {
    /// The setting's identity in the tune.
    pub id: String,
    pub name: String,
    pub direction: IoDirection,
    /// What the tune assigns it to, in the tune's own words.
    pub assigned: String,
    pub in_use: bool,
    /// The pin the assignment sits on, such as `A31`, when it is a pin.
    pub pin: Option<String>,
    /// Whether the tune lets this assignment be changed.
    pub editable: bool,
}

/// One input or output a function could be assigned to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IoChoice {
    /// The name the tune stores.
    pub name: String,
    /// What kind it is, such as `Half Bridge Output`, for grouping.
    pub kind: String,
    /// Its pin, such as `A31`, when it has one.
    pub pin: Option<String>,
}

/// The ECU's inputs and outputs as the tune assigns them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IoMap {
    pub functions: Vec<IoFunction>,
    /// Empty when this ECU model's pin table is not known.
    pub pins: Vec<IoPin>,
    /// Connector name and how many pins sit in each row, looking at the ECU.
    pub connectors: Vec<(String, Vec<u16>)>,
    /// Anything the screen should say about how complete this is.
    pub note: String,
}

impl IoMap {
    /// The pin a function's assignment sits on, when it is a pin.
    pub fn pin_of(&self, function: &IoFunction) -> Option<&IoPin> {
        let label = function.pin.as_deref()?;
        self.pins.iter().find(|pin| pin.label() == label)
    }

    /// Functions assigned to a pin.
    pub fn users<'a>(&'a self, pin: &IoPin) -> impl Iterator<Item = &'a IoFunction> {
        let label = pin.label();
        self.functions
            .iter()
            .filter(move |function| function.in_use && function.pin.as_deref() == Some(&label))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelInfo {
    pub id: String,
    pub name: String,
    pub unit: String,
}

/// Streaming channels from a connected ECU. Provisional; no adapter
/// implements it.
pub trait LiveData: Send + Sync {
    fn channels(&self) -> EcuResult<Vec<ChannelInfo>>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteReceipt {
    /// True only when the tune was read back and matched what was sent.
    pub readback_verified: bool,
}

/// Tune transfer with a connected ECU. Provisional; no adapter implements it.
pub trait DeviceLink: Send + Sync {
    fn read_tune(&self) -> EcuResult<Vec<u8>>;
    fn write_tune(&self, output: &ExportOutput) -> EcuResult<WriteReceipt>;
}

/// One supported ECU family or file layout.
pub trait EcuAdapter: Send + Sync {
    fn descriptor(&self) -> AdapterDescriptor;
    fn inputs(&self) -> Vec<InputSlot>;
    /// Cheap check from the file name and the first bytes of the file. It
    /// never grants support: [`EcuAdapter::open`] still validates everything.
    fn detect(&self, file_name: &str, head: &[u8]) -> Detection;
    fn open(&self, sources: &[SourceBytes<'_>]) -> EcuResult<Box<dyn TuneDocument>>;
    /// Look for this kind of ECU on the cables plugged into this
    /// computer, with no tune open. As [`TuneDocument::live_find`].
    fn live_find(&self, _wait: std::time::Duration) -> Vec<(String, String)> {
        Vec::new()
    }
    /// The endings of the files that belong on the [`Shelf`]: those that
    /// can say what an ECU's values are when no tune is open. Empty when
    /// the plugin cannot read an ECU that way.
    fn shelved(&self) -> &'static [&'static str] {
        &[]
    }
    /// Read the values an ECU holds with no tune open: ask the ECU what
    /// it runs, find the file on the shelf that describes it, and read.
    /// Nothing in the ECU is changed. Gives the place on the shelf of the
    /// file to open as the tune, and what was read to open it with.
    fn live_fetch_whole(
        &self,
        _address: &str,
        _shelf: &Shelf<'_>,
        _notes: &mut Vec<String>,
    ) -> EcuResult<(usize, Fetched)> {
        Err(EcuError::not_supported(
            "This kind of ECU cannot be read with no tune open yet.",
        ))
    }
    fn live_data(&self) -> Option<&dyn LiveData> {
        None
    }
    fn device_link(&self) -> Option<&dyn DeviceLink> {
        None
    }
}

/// Check chosen inputs against an adapter's slots: every key known, none
/// repeated and every required slot present.
pub fn check_inputs(slots: &[InputSlot], sources: &[SourceBytes<'_>]) -> EcuResult<()> {
    let mut seen = BTreeSet::new();
    for source in sources {
        if !slots.iter().any(|slot| slot.key == source.key) {
            return Err(EcuError::inputs(format!(
                "This ECU does not take a \"{}\" file.",
                source.key
            )));
        }
        if !seen.insert(source.key) {
            return Err(EcuError::inputs(format!(
                "Choose one \"{}\" file only.",
                source.key
            )));
        }
    }
    if let Some(missing) = slots
        .iter()
        .find(|slot| slot.required && !seen.contains(slot.key))
    {
        return Err(EcuError::inputs(format!("Choose the {}.", missing.label)));
    }
    Ok(())
}

/// The adapters an application offers, in a fixed order.
#[derive(Default)]
pub struct AdapterRegistry {
    adapters: Vec<Box<dyn EcuAdapter>>,
}

impl AdapterRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Every adapter built into this crate.
    pub fn builtin() -> Self {
        let mut registry = Self::new();
        registry
            .register(Box::new(motec_m1::MotecM1))
            .expect("built-in adapter identifiers are unique");
        registry
            .register(Box::new(haltech_txt::HaltechBaseTxt))
            .expect("built-in adapter identifiers are unique");
        registry
            .register(Box::new(megasquirt::MegaSquirt))
            .expect("built-in adapter identifiers are unique");
        registry
    }

    pub fn register(&mut self, adapter: Box<dyn EcuAdapter>) -> EcuResult<()> {
        let id = adapter.descriptor().id;
        if id.is_empty() || self.find(id).is_some() {
            return Err(EcuError::invalid(format!(
                "ECU adapter identifier \"{id}\" is empty or already registered."
            )));
        }
        self.adapters.push(adapter);
        Ok(())
    }

    pub fn adapters(&self) -> impl Iterator<Item = &dyn EcuAdapter> {
        self.adapters.iter().map(Box::as_ref)
    }

    pub fn find(&self, id: &str) -> Option<&dyn EcuAdapter> {
        self.adapters()
            .find(|adapter| adapter.descriptor().id == id)
    }

    /// Adapters that may read this file, strongest detection first, keeping
    /// registration order within the same strength. Two exact matches are
    /// both returned: the caller asks the user rather than guessing.
    pub fn detect(&self, file_name: &str, head: &[u8]) -> Vec<(&dyn EcuAdapter, Detection)> {
        let mut found: Vec<_> = self
            .adapters()
            .map(|adapter| (adapter, adapter.detect(file_name, head)))
            .filter(|(_, detection)| *detection != Detection::No)
            .collect();
        found.sort_by_key(|(_, detection)| std::cmp::Reverse(*detection));
        found
    }
}
