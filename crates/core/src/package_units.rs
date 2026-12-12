//! Explicitly linked MoTeC display units; source/session/export values remain native.
use crate::{
    CalibrationCell, CalibrationDocument, CalibrationItem, CalibrationItemKind, Result, fail,
};
use flate2::{Decompress, FlushDecompress, Status as ZlibStatus};
use lzma_rust2::{Action, CheckType, Status, XzStream};
use roxmltree::{Document, Node};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

const MAX_INPUT: usize = 64 * 1024 * 1024;
const MAX_PAYLOAD: usize = 64 * 1024 * 1024;
const MAX_LAYER: usize = 32 * 1024 * 1024;
const MAX_STREAMS: usize = 16;
const XZ_MEMORY_KIB: u32 = 64 * 1024;
const PACKAGE_MAGIC: &[u8] = b"Mo\0\0\x01\0\0\x0e";
const ARCHIVE_MAGIC: &[u8] = b"\xff\xff\0\0Mo\0\x1e\x01\0\0\x14";
const ARCHIVE_ROOT: &[u8] = b"Mo\0\0\x01\0\0\x14";
const DEFINITION_MAGIC: &[u8] = b"Mo\0\0\x02\x01\0\x2c";
const XZ_MAGIC: &[u8] = b"\xfd7zXZ\0";
const TABLES: [TableDescriptor; 22] = [
    TableDescriptor::new(
        "Alternative Fuel.Ignition Timing",
        BodyQuantity::Timing,
        Some(AxisSemantic::Load),
        Some(AxisSemantic::IgnitionSwitch),
    ),
    TableDescriptor::new(
        "Ignition.Timing.Main",
        BodyQuantity::Timing,
        Some(AxisSemantic::Load),
        Some(AxisSemantic::IgnitionSwitch),
    ),
    TableDescriptor::new(
        "Engine.Efficiency.Value",
        BodyQuantity::Percent,
        Some(AxisSemantic::Manifold),
        Some(AxisSemantic::Ambient),
    ),
    TableDescriptor::new(
        "Fuel.Mixture Aim.Main",
        BodyQuantity::Mixture,
        Some(AxisSemantic::Manifold),
        Some(AxisSemantic::FuelSwitch),
    ),
    TableDescriptor::new(
        "Alternative Fuel.Mixture Aim",
        BodyQuantity::Mixture,
        Some(AxisSemantic::Manifold),
        Some(AxisSemantic::FuelSwitch),
    ),
    TableDescriptor::new(
        "Alternative Fuel.Contribution Efficiency",
        BodyQuantity::Percent,
        Some(AxisSemantic::Manifold),
        None,
    ),
    TableDescriptor::new(
        "Alternative Fuel.Timing.Primary",
        BodyQuantity::Timing,
        Some(AxisSemantic::Manifold),
        None,
    ),
    TableDescriptor::new(
        "Alternative Fuel.Timing.Secondary",
        BodyQuantity::Timing,
        Some(AxisSemantic::Manifold),
        None,
    ),
    TableDescriptor::new(
        "Fuel.Timing.Primary.Main",
        BodyQuantity::Timing,
        Some(AxisSemantic::Manifold),
        None,
    ),
    TableDescriptor::new(
        "Fuel.Timing.Secondary.Main",
        BodyQuantity::Timing,
        Some(AxisSemantic::Manifold),
        None,
    ),
    TableDescriptor::new(
        "Fuel.Timing.Primary.Limit",
        BodyQuantity::Timing,
        None,
        None,
    ),
    TableDescriptor::new(
        "Fuel.Timing.Primary.Makeup",
        BodyQuantity::Timing,
        None,
        None,
    ),
    TableDescriptor::new(
        "Fuel.Timing.Secondary.Limit",
        BodyQuantity::Timing,
        None,
        None,
    ),
    TableDescriptor::new(
        "Fuel.Timing.Secondary.Makeup",
        BodyQuantity::Timing,
        None,
        None,
    ),
    TableDescriptor::new(
        "Fuel.Film.Primary.Fast.Part.Value",
        BodyQuantity::Percent,
        None,
        None,
    ),
    TableDescriptor::new(
        "Fuel.Film.Secondary.Fast.Part.Value",
        BodyQuantity::Percent,
        None,
        None,
    ),
    TableDescriptor::new(
        "Ignition.Cylinder 1.Trim.Main.Value",
        BodyQuantity::Timing,
        Some(AxisSemantic::Load),
        None,
    ),
    TableDescriptor::new(
        "Ignition.Cylinder 2.Trim.Main.Value",
        BodyQuantity::Timing,
        Some(AxisSemantic::Load),
        None,
    ),
    TableDescriptor::new(
        "Ignition.Cylinder 3.Trim.Main.Value",
        BodyQuantity::Timing,
        Some(AxisSemantic::Load),
        None,
    ),
    TableDescriptor::new(
        "Ignition.Cylinder 4.Trim.Main.Value",
        BodyQuantity::Timing,
        Some(AxisSemantic::Load),
        None,
    ),
    TableDescriptor::new(
        "Ignition.Cylinder 5.Trim.Main.Value",
        BodyQuantity::Timing,
        Some(AxisSemantic::Load),
        None,
    ),
    TableDescriptor::new(
        "Ignition.Cylinder 6.Trim.Main.Value",
        BodyQuantity::Timing,
        Some(AxisSemantic::Load),
        None,
    ),
];
const SPEED: &str = "Engine.Speed.Reference.Engine Speed";
const LOAD: &str = "Engine.Load.Normalised.Value";
const SWITCH: &str = "Driver.Ignition Timing Main Switch.Value";
const MANIFOLD: &str = "Inlet.Manifold.Pressure.Value";
const AMBIENT: &str = "Ambient.Pressure.Value";
const FUEL_SWITCH: &str = "Driver.Fuel Mixture Aim Main Switch.Value";

#[derive(Debug, Clone)]
struct Identity {
    source_path: Option<PathBuf>,
    source_hash: String,
    definition_hash: String,
    firmware_id: String,
    project_name: String,
}
#[derive(Debug, Clone)]
struct TableDefinition {
    capacities: [u32; 3],
    minimum: f32,
    maximum: f32,
    quantity: BodyQuantity,
    label_precision: usize,
    axes: [Option<AxisDefinition>; 3],
}
#[derive(Debug, Clone, Copy)]
enum BodyQuantity {
    Timing,
    Percent,
    Mixture,
}
impl BodyQuantity {
    fn native_unit(self) -> &'static str {
        match self {
            Self::Timing => "deg",
            Self::Percent => "ratio",
            Self::Mixture => "LA",
        }
    }
    fn display_unit(self) -> &'static str {
        match self {
            Self::Timing => "°BTDC",
            Self::Percent => "%",
            Self::Mixture => "LA",
        }
    }
    fn display_value(self, native: f32) -> f64 {
        match self {
            Self::Timing => -f64::from(native),
            Self::Percent => f64::from(native) * 100.0,
            Self::Mixture => f64::from(native),
        }
    }
}
#[derive(Debug, Clone, Copy)]
enum AxisSemantic {
    Speed,
    Load,
    Manifold,
    Ambient,
    IgnitionSwitch,
    FuelSwitch,
}
impl AxisSemantic {
    fn name(self) -> &'static str {
        match self {
            Self::Speed => SPEED,
            Self::Load => LOAD,
            Self::Manifold => MANIFOLD,
            Self::Ambient => AMBIENT,
            Self::IgnitionSwitch => SWITCH,
            Self::FuelSwitch => FUEL_SWITCH,
        }
    }
}
#[derive(Debug, Clone, Copy)]
struct TableDescriptor {
    name: &'static str,
    quantity: BodyQuantity,
    axes: [Option<AxisSemantic>; 3],
}
impl TableDescriptor {
    const fn new(
        name: &'static str,
        quantity: BodyQuantity,
        y: Option<AxisSemantic>,
        z: Option<AxisSemantic>,
    ) -> Self {
        Self {
            name,
            quantity,
            axes: [Some(AxisSemantic::Speed), y, z],
        }
    }
}
fn table_descriptor(name: &str) -> Option<&'static TableDescriptor> {
    TABLES.iter().find(|table| table.name == name)
}
#[derive(Debug, Clone)]
enum AxisDefinition {
    Speed {
        precision: usize,
    },
    Load {
        precision: usize,
    },
    Pressure {
        precision: usize,
        absolute: bool,
    },
    Switch {
        labels: Option<HashMap<u32, String>>,
    },
}
impl AxisDefinition {
    fn projection(&self) -> Option<Projection> {
        match *self {
            Self::Speed { precision } => Some(Projection::Speed { precision }),
            Self::Load { precision } => Some(Projection::Load { precision }),
            Self::Pressure {
                precision,
                absolute,
            } => Some(Projection::Pressure {
                precision,
                absolute,
            }),
            Self::Switch { .. } => None,
        }
    }
    fn native_type(&self) -> &'static str {
        if matches!(self, Self::Switch { .. }) {
            "enum"
        } else {
            "f32"
        }
    }
    fn native_unit(&self) -> &'static str {
        self.projection().map_or("", Projection::native_unit)
    }
}
#[derive(Debug, Clone)]
pub struct PackageUnits {
    identity: Identity,
    tables: HashMap<String, TableDefinition>,
    pressure_displays: PressurePreferences,
    /// Read with `from_bytes_leaving_out`: a table this reader does not
    /// recognise was left out, and is left unbound too.
    left_out: bool,
}
#[derive(Debug, Clone, Copy)]
struct PressurePreference {
    native_unit: &'static str,
    display_unit: &'static str,
}
type PressurePreferences = HashMap<(String, String), PressurePreference>;
struct ParsedDefinition {
    project_name: String,
    firmware_id: String,
    tables: HashMap<String, TableDefinition>,
    pressure_displays: PressurePreferences,
}
#[derive(Debug, Clone, Copy)]
enum Projection {
    Body {
        quantity: BodyQuantity,
        minimum: f32,
        maximum: f32,
        precision: usize,
    },
    Speed {
        precision: usize,
    },
    Load {
        precision: usize,
    },
    Pressure {
        precision: usize,
        absolute: bool,
    },
    PressureDisplay {
        native_unit: &'static str,
        display_unit: &'static str,
        axis: bool,
    },
}
impl Projection {
    fn axis_value(self, native: f64) -> Option<f64> {
        match self {
            Self::Speed { .. } => Some(native / 6.0),
            Self::Load { .. } => Some(native * 100.0),
            Self::Pressure { .. } => Some(pressure_pa_to_kpa(native)),
            Self::PressureDisplay { axis: true, .. } => Some(pressure_pa_to_kpa(native)),
            Self::Body { .. } | Self::PressureDisplay { axis: false, .. } => None,
        }
    }
    fn native_unit(self) -> &'static str {
        match self {
            Self::Body { quantity, .. } => quantity.native_unit(),
            Self::Speed { .. } => "deg/s",
            Self::Load { .. } => "ratio",
            Self::Pressure { .. } => "Pa",
            Self::PressureDisplay { native_unit, .. } => native_unit,
        }
    }
    fn display_unit(self) -> &'static str {
        match self {
            Self::Body { quantity, .. } => quantity.display_unit(),
            Self::Speed { .. } => "rpm",
            Self::Load { .. } => "%",
            Self::Pressure {
                absolute: false, ..
            } => "kPa",
            Self::Pressure { absolute: true, .. } => "kPa a",
            Self::PressureDisplay { display_unit, .. } => display_unit,
        }
    }
}
/// Why the leading active sites stop in a stored native axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AxisTermination {
    Capacity,
    Repeated,
    Decreased,
}

/// Native site identities retained by the active display, without changing stored cells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveAxisSites {
    pub sites: Vec<u32>,
    pub stored_count: usize,
    pub termination: AxisTermination,
}

/// Definition-bound active axes. Undeclared axes remain absent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveTableShape {
    pub axes: [Option<ActiveAxisSites>; 3],
}

#[derive(Debug, Clone)]
pub struct DisplayProfile {
    package: Identity,
    calibration_hash: String,
    identity: String,
    item_ids: HashSet<String>,
    projections: HashMap<String, Projection>,
    tables: HashMap<String, TableDefinition>,
    read_only_axes: HashSet<String>,
}

impl PackageUnits {
    pub fn from_bytes(bytes: &[u8], _name: impl Into<String>) -> Result<Self> {
        Self::read(bytes, false)
    }
    /// As `from_bytes`, but a table this firmware declares in a way not
    /// seen before is left out, not refused. Such a table is then left
    /// unbound by `bind`, for the caller to describe from the package's
    /// own declaration.
    pub fn from_bytes_leaving_out(bytes: &[u8]) -> Result<Self> {
        Self::read(bytes, true)
    }
    fn read(bytes: &[u8], leave_out: bool) -> Result<Self> {
        let package = package_bytes(bytes)?;
        let definition = decode_definition(&package)?;
        let ParsedDefinition {
            project_name,
            firmware_id,
            tables,
            pressure_displays,
        } = parse_definition(&definition[12..], leave_out)?;
        Ok(Self {
            identity: Identity {
                source_path: None,
                source_hash: hash(bytes),
                definition_hash: hash(&definition),
                firmware_id,
                project_name,
            },
            tables,
            pressure_displays,
            left_out: leave_out,
        })
    }
    pub fn load_file(path: impl AsRef<Path>) -> Result<Self> {
        let absolute = std::path::absolute(path).map_err(|e| fail(e.to_string()))?;
        let source = crate::offline_file::SourceFile::open(&absolute, MAX_INPUT).map_err(fail)?;
        Self::from_bytes(&source.bytes, source.path.to_string_lossy())?.with_source_file(&source)
    }
    pub(crate) fn with_source_file(
        mut self,
        source: &crate::offline_file::SourceFile,
    ) -> Result<Self> {
        if self.source_hash() != source.sha256 {
            return Err(fail(
                "Package file provenance differs from the parsed bytes",
            ));
        }
        source.check().map_err(fail)?;
        self.identity.source_path = Some(source.path.clone());
        Ok(self)
    }
    /// Original file path captured and verified at load time, not a freshness guarantee.
    pub fn source_path(&self) -> Option<&Path> {
        self.identity.source_path.as_deref()
    }
    /// Bind affected definitions to this immutable snapshot; CFG does not assert firmware identity.
    pub fn bind(&self, document: &CalibrationDocument) -> Result<DisplayProfile> {
        let mut item_ids = HashSet::new();
        let mut projections = HashMap::new();
        let mut tables = HashMap::new();
        let mut read_only_axes = HashSet::new();
        for item in document
            .items()
            .iter()
            .filter(|item| table_descriptor(item.name()).is_some())
        {
            // A table the strict reader left out of this package is left
            // out here too, for the plugin to describe from the package.
            let definition = match self.tables.get(item.name()) {
                Some(definition) => definition,
                None if self.left_out => continue,
                None => {
                    return Err(fail(format!(
                        "Package has no supported definition for {}",
                        item.name()
                    )));
                }
            };
            if item.kind() != CalibrationItemKind::Table
                || item.native_type() != "f32"
                || item.unit() != definition.quantity.native_unit()
                || item.cells().is_empty()
                || item.axes().len() != definition.axes.iter().flatten().count()
            {
                return Err(fail(format!(
                    "Native metadata or axes do not match the supported definition: {}",
                    item.name()
                )));
            }
            for cell in item.cells() {
                validate_cell(cell, "f32", definition.quantity.native_unit())?;
                if cell
                    .coordinates()
                    .iter()
                    .zip(definition.capacities)
                    .any(|(&coordinate, capacity)| coordinate >= capacity)
                {
                    return Err(fail("Stored table site exceeds package capacity"));
                }
                projections.insert(
                    cell.id().into(),
                    Projection::Body {
                        quantity: definition.quantity,
                        minimum: definition.minimum,
                        maximum: definition.maximum,
                        precision: definition.label_precision,
                    },
                );
            }
            for (index, name) in ["X", "Y", "Z"].into_iter().enumerate() {
                let mut matching_axes = item.axes().iter().filter(|axis| axis.name() == name);
                let axis = matching_axes.next();
                if matching_axes.next().is_some() {
                    return Err(fail("Ambiguous stored table axis"));
                }
                let (axis_definition, axis) = match (definition.axes[index].as_ref(), axis) {
                    (None, None) => continue,
                    (Some(definition), Some(axis)) => (definition, axis),
                    _ => {
                        return Err(fail(
                            "Stored table axes differ from the supported definition",
                        ));
                    }
                };
                let native_type = axis_definition.native_type();
                let native_unit = axis_definition.native_unit();
                if axis.native_type() != native_type
                    || axis.unit() != native_unit
                    || axis.cells().is_empty()
                {
                    return Err(fail(format!(
                        "Native {name} metadata does not match the package"
                    )));
                }
                for cell in axis.cells() {
                    read_only_axes.insert(cell.id().into());
                    if native_type == "f32" {
                        validate_cell(cell, native_type, native_unit)?;
                    } else if cell.native_type() != native_type || cell.unit() != native_unit {
                        return Err(fail("Native Z metadata does not match the package"));
                    }
                    if cell.coordinates().iter().enumerate().any(
                        |(coordinate_index, &coordinate)| {
                            if coordinate_index == index {
                                coordinate >= definition.capacities[index]
                            } else {
                                coordinate != 0
                            }
                        },
                    ) {
                        return Err(fail(
                            "Stored table axis site exceeds or ambiguously projects package capacity",
                        ));
                    }
                    if let Some(projection) = axis_definition.projection() {
                        projections.insert(cell.id().into(), projection);
                    }
                }
            }
            item_ids.insert(item.id().into());
            tables.insert(item.id().into(), definition.clone());
        }
        if item_ids.is_empty() {
            return Err(fail(
                "No compatible supported table is present in this configuration",
            ));
        }
        // Explicit native pressure units determine scaling, not the item's name.
        // This display-only coverage does not declare additional supported tables.
        for item in document.items() {
            if item.native_type() == "f32"
                && pressure_container_unit(item.unit(), item.cells()).is_some()
            {
                let role = if item.kind() == CalibrationItemKind::Parameter {
                    "Parameter"
                } else {
                    "Body"
                };
                for cell in item.cells() {
                    if let Some(native_unit) = eligible_pressure_cell(cell) {
                        projections.entry(cell.id().into()).or_insert(
                            Projection::PressureDisplay {
                                native_unit,
                                display_unit: self.pressure_display_unit(
                                    item.name(),
                                    role,
                                    native_unit,
                                ),
                                axis: false,
                            },
                        );
                    }
                }
            }
            for axis in item.axes() {
                if axis.declared_native_type() != Some("f32")
                    || axis.declared_unit() != Some(axis.unit())
                    || pressure_container_unit(axis.unit(), axis.cells()).is_none()
                {
                    continue;
                }
                for cell in axis.cells() {
                    if let Some(native_unit) = eligible_pressure_cell(cell) {
                        projections.entry(cell.id().into()).or_insert(
                            Projection::PressureDisplay {
                                native_unit,
                                display_unit: self.pressure_display_unit(
                                    item.name(),
                                    axis.name(),
                                    native_unit,
                                ),
                                axis: true,
                            },
                        );
                        read_only_axes.insert(cell.id().into());
                    }
                }
            }
        }
        Ok(DisplayProfile {
            package: self.identity.clone(),
            calibration_hash: document.source_hash().into(),
            identity: format!(
                "{}:{}:{}",
                self.source_hash(),
                self.definition_hash(),
                document.source_hash()
            ),
            item_ids,
            projections,
            tables,
            read_only_axes,
        })
    }
    fn pressure_display_unit(&self, item: &str, role: &str, native_unit: &str) -> &'static str {
        self.pressure_displays
            .get(&(item.into(), role.into()))
            .filter(|preference| preference.native_unit == native_unit)
            .map_or("kPa", |preference| preference.display_unit)
    }
    pub fn source_hash(&self) -> &str {
        &self.identity.source_hash
    }
    pub fn definition_hash(&self) -> &str {
        &self.identity.definition_hash
    }
    pub fn firmware_id(&self) -> &str {
        &self.identity.firmware_id
    }
    pub fn project_name(&self) -> &str {
        &self.identity.project_name
    }
}
impl DisplayProfile {
    /// Returns trusted active display sites for this profile's original document.
    /// Numeric axes use their finite, strictly increasing native-f32 leading prefix.
    /// This is restricted to supported definition-bound tables with complete stored
    /// capacity; reordered, incomplete or ambiguous axes fall back to stored display.
    /// A present axis with one active site is effectively constant; this does not
    /// assert that a persisted enable/disable flag exists.
    pub fn active_shape(
        &self,
        document: &CalibrationDocument,
        item_id: &str,
    ) -> Option<ActiveTableShape> {
        if document.source_hash() != self.calibration_hash {
            return None;
        }
        let definition = self.tables.get(item_id)?;
        let item = document.items().iter().find(|item| item.id() == item_id)?;
        let body_unit = definition.quantity.native_unit();
        if item.kind() != CalibrationItemKind::Table
            || !item.has_body_container()
            || item.native_type() != "f32"
            || item.unit() != body_unit
            || item.declared_native_type() != Some("f32")
            || item.declared_unit() != Some(body_unit)
            || item.axes().len() != definition.axes.iter().flatten().count()
        {
            return None;
        }
        let body_count = definition
            .capacities
            .iter()
            .try_fold(1usize, |count, &capacity| {
                count.checked_mul(capacity as usize)
            })?;
        if body_count == 0 || body_count > crate::MAX_CELLS || item.cells().len() != body_count {
            return None;
        }
        let mut body_sites = HashSet::with_capacity(body_count);
        for cell in item.cells() {
            if cell.native_type() != "f32"
                || cell.unit() != body_unit
                || crate::number::parse(cell.original_text()).is_none()
                || cell
                    .coordinates()
                    .iter()
                    .zip(definition.capacities)
                    .any(|(&coordinate, capacity)| coordinate >= capacity)
                || !body_sites.insert(cell.coordinates())
            {
                return None;
            }
        }

        let mut axes = [None, None, None];
        for (dimension, name) in ["X", "Y", "Z"].into_iter().enumerate() {
            let mut matching = item.axes().iter().filter(|axis| axis.name() == name);
            let (Some(axis_definition), Some(axis)) =
                (definition.axes[dimension].as_ref(), matching.next())
            else {
                if definition.axes[dimension].is_some()
                    || item.axes().iter().any(|axis| axis.name() == name)
                {
                    return None;
                }
                continue;
            };
            let stored_count = definition.capacities[dimension] as usize;
            if matching.next().is_some()
                || !axis.has_cells_container()
                || axis.native_type() != axis_definition.native_type()
                || axis.unit() != axis_definition.native_unit()
                || axis.declared_native_type() != Some(axis_definition.native_type())
                || axis.declared_unit() != Some(axis_definition.native_unit())
                || stored_count == 0
                || axis.cells().len() != stored_count
            {
                return None;
            }
            for (site, cell) in axis.cells().iter().enumerate() {
                if cell.native_type() != axis_definition.native_type()
                    || cell.unit() != axis_definition.native_unit()
                    || !crate::unflagged_state(cell.state())
                    || cell
                        .coordinates()
                        .iter()
                        .enumerate()
                        .any(|(index, &coordinate)| {
                            coordinate != if index == dimension { site as u32 } else { 0 }
                        })
                {
                    return None;
                }
            }
            let (active_count, termination) = match axis_definition {
                AxisDefinition::Switch { labels } => {
                    let labels = labels.as_ref()?;
                    if labels.len() != 2 || stored_count != labels.len() {
                        return None;
                    }
                    let mut keys = HashSet::new();
                    for cell in axis.cells() {
                        let key = exact_ab_key(cell.original_text())?;
                        if !labels.contains_key(&key) || !keys.insert(key) {
                            return None;
                        }
                    }
                    (stored_count, AxisTermination::Capacity)
                }
                _ => {
                    // Validate even the tail: invalid data is not an inactive-site marker.
                    let values: Vec<f32> = axis
                        .cells()
                        .iter()
                        .map(|cell| crate::number::parse(cell.original_text()))
                        .collect::<Option<_>>()?;
                    values
                        .windows(2)
                        .enumerate()
                        .find_map(|(index, pair)| {
                            (pair[1] <= pair[0]).then_some((
                                index + 1,
                                if pair[1] == pair[0] {
                                    AxisTermination::Repeated
                                } else {
                                    AxisTermination::Decreased
                                },
                            ))
                        })
                        .unwrap_or((stored_count, AxisTermination::Capacity))
                }
            };
            axes[dimension] = Some(ActiveAxisSites {
                sites: (0..active_count as u32).collect(),
                stored_count,
                termination,
            });
        }
        Some(ActiveTableShape { axes })
    }

    /// Quantity names are available only for definition-bound X/Y axes.
    pub fn axis_name(&self, item: &CalibrationItem, axis: &str) -> Option<&'static str> {
        let index = match axis {
            "X" => 0,
            "Y" => 1,
            _ => return None,
        };
        match self.tables.get(item.id())?.axes[index].as_ref()? {
            AxisDefinition::Speed { .. } => Some("Engine Speed"),
            AxisDefinition::Load { .. } => Some("Engine Load"),
            AxisDefinition::Pressure {
                absolute: false, ..
            } => Some("Inlet Manifold Pressure"),
            _ => None,
        }
    }
    /// Exact projected axis values are independent of formatted heading precision.
    pub fn axis_numeric_value(&self, cell: &CalibrationCell, text: &str) -> Option<f64> {
        self.projection(cell)?
            .axis_value(f64::from(crate::number::parse(text)?))
    }
    /// Exact projected value for arithmetic, independent of labels and edit text formatting.
    /// Unprojected f32 cells retain their exact native binary32 value widened to f64.
    pub fn display_numeric_value(&self, cell: &CalibrationCell, text: &str) -> Option<f64> {
        if cell.native_type() != "f32" {
            return None;
        }
        let native = crate::number::parse(text)?;
        Some(match self.projection(cell) {
            Some(Projection::Body { quantity, .. }) => quantity.display_value(native),
            Some(Projection::PressureDisplay { .. }) => pressure_pa_to_kpa(f64::from(native)),
            Some(projection) => projection.axis_value(f64::from(native))?,
            None => f64::from(native),
        })
    }
    fn projection(&self, cell: &CalibrationCell) -> Option<Projection> {
        self.projections
            .get(cell.id())
            .copied()
            .filter(|projection| {
                cell.native_type() == "f32" && cell.unit() == projection.native_unit()
            })
    }
    pub fn display_text(&self, cell: &CalibrationCell, text: &str) -> String {
        if let Some(projection) = self.projection(cell)
            && let Some(value) = crate::number::parse(text)
        {
            return match projection {
                Projection::Body {
                    quantity: BodyQuantity::Percent,
                    ..
                } => (f64::from(value) * 100.0).to_string(),
                Projection::Body {
                    quantity: BodyQuantity::Timing,
                    ..
                } => crate::compact_native_number(&(-value).to_string()),
                Projection::Body {
                    quantity: BodyQuantity::Mixture,
                    ..
                } => crate::compact_native_number(text),
                Projection::PressureDisplay { .. } => {
                    pressure_pa_to_kpa(f64::from(value)).to_string()
                }
                Projection::Speed { precision }
                | Projection::Load { precision }
                | Projection::Pressure { precision, .. } => format!(
                    "{:.*}",
                    precision,
                    projection
                        .axis_value(f64::from(value))
                        .expect("axis projection")
                ),
            };
        }
        if cell.native_type() == "f32" {
            crate::compact_native_number(text)
        } else {
            text.into()
        }
    }
    /// Read-only table labels are separate from reversible edit and clipboard text.
    pub fn table_label(&self, cell: &CalibrationCell, text: &str) -> String {
        if matches!(
            self.projection(cell),
            Some(Projection::PressureDisplay { .. })
        ) && let Some(value) = crate::number::parse(text)
        {
            return format!("{:.1}", pressure_pa_to_kpa(f64::from(value)));
        }
        if let Some(Projection::Body {
            quantity,
            precision,
            ..
        }) = self.projection(cell)
            && let Some(value) = crate::number::parse(text)
        {
            return format!("{:.*}", precision, quantity.display_value(value));
        }
        self.display_text(cell, text)
    }
    pub fn display_unit<'a>(&'a self, cell: &'a CalibrationCell) -> &'a str {
        match self.projection(cell) {
            Some(projection) => projection.display_unit(),
            None => cell.unit(),
        }
    }
    pub fn native_input(&self, cell: &CalibrationCell, text: &str) -> Result<String> {
        if self.read_only_axes.contains(cell.id()) {
            return Err(fail("Package table axes are inspection-only"));
        }
        match self.projection(cell) {
            Some(Projection::PressureDisplay { axis: false, .. }) => {
                if !cell.is_editable() {
                    return Err(fail("This pressure cell is inspection-only"));
                }
                let text = text.trim_matches([' ', '\t', '\r', '\n']);
                let invalid = || {
                    fail(
                        "That is not a pressure this table can hold. Type a number in kPa, such as 150 or 150.5.",
                    )
                };
                let display = precise_display_input(text).ok_or_else(invalid)?;
                let native = native_float(display * 1000.0).ok_or_else(invalid)?;
                Ok(crate::number::canonical(native))
            }
            Some(Projection::Body {
                quantity,
                minimum,
                maximum,
                ..
            }) => {
                if !cell.is_editable() {
                    return Err(fail("This package table cell is inspection-only"));
                }
                let text = text.trim_matches([' ', '\t', '\r', '\n']);
                let invalid = || {
                    fail(
                        "That is not a number this table can hold. Type a number, such as 85 or 85.5.",
                    )
                };
                let native = match quantity {
                    BodyQuantity::Timing => -crate::number::parse(text).ok_or_else(invalid)?,
                    BodyQuantity::Mixture => crate::number::parse(text).ok_or_else(invalid)?,
                    BodyQuantity::Percent => {
                        let display = precise_display_input(text).ok_or_else(invalid)?;
                        let native = display / 100.0;
                        if native == 0.0 && display != 0.0 {
                            return Err(invalid());
                        }
                        native_float(native).ok_or_else(invalid)?
                    }
                };
                body_native_text(native, quantity, minimum, maximum)
            }
            Some(_) => Err(fail("Package table axes are inspection-only")),
            None => Ok(text.into()),
        }
    }
    /// Convert a computed display value directly to binary32, avoiding a decimal midpoint hop.
    /// Typed Set input continues through `native_input` and its original decimal parser.
    pub(crate) fn native_numeric_input(
        &self,
        cell: &CalibrationCell,
        value: f64,
    ) -> Result<String> {
        if self.read_only_axes.contains(cell.id()) {
            return Err(fail("Package table axes are inspection-only"));
        }
        if !cell.is_editable() {
            return Err(fail("This cell is inspection-only"));
        }
        let invalid = || {
            fail(
                "Arithmetic result must retain a finite native float32 value without nonzero underflow",
            )
        };
        match self.projection(cell) {
            Some(Projection::PressureDisplay { axis: false, .. }) => {
                let native = native_float(value * 1000.0).ok_or_else(invalid)?;
                Ok(crate::number::canonical(native))
            }
            Some(Projection::Body {
                quantity,
                minimum,
                maximum,
                ..
            }) => {
                let numeric = match quantity {
                    BodyQuantity::Timing => -value,
                    BodyQuantity::Mixture => value,
                    BodyQuantity::Percent => {
                        let numeric = value / 100.0;
                        if numeric == 0.0 && value != 0.0 {
                            return Err(invalid());
                        }
                        numeric
                    }
                };
                let native = native_float(numeric).ok_or_else(invalid)?;
                body_native_text(native, quantity, minimum, maximum)
            }
            Some(_) => Err(fail("Package table axes are inspection-only")),
            None => native_float(value)
                .map(crate::number::canonical)
                .ok_or_else(invalid),
        }
    }
    /// Resolve a verified label from the actual stored Z heading, never its site number.
    pub fn slice_label(&self, item: &CalibrationItem, z_site: u32) -> Option<String> {
        let definition = self.tables.get(item.id())?;
        let z_definition = definition.axes[2].as_ref()?;
        let mut axes = item.axes().iter().filter(|axis| axis.name() == "Z");
        let axis = axes.next()?;
        if axes.next().is_some()
            || axis.native_type() != z_definition.native_type()
            || axis.unit() != z_definition.native_unit()
        {
            return None;
        }
        let mut headings = axis.cells().iter().filter(|cell| cell.z() == z_site);
        let cell = headings.next()?;
        if headings.next().is_some()
            || cell.x() != 0
            || cell.y() != 0
            || cell.native_type() != axis.native_type()
            || cell.unit() != axis.unit()
        {
            return None;
        }
        match z_definition {
            AxisDefinition::Switch { labels } => labels
                .as_ref()?
                .get(&exact_ab_key(cell.original_text())?)
                .cloned(),
            AxisDefinition::Pressure { .. } => {
                crate::number::parse(cell.original_text())?;
                Some(format!(
                    "{} {}",
                    self.display_text(cell, cell.original_text()),
                    self.display_unit(cell)
                ))
            }
            _ => None,
        }
    }
    /// Finite supported native Y headings ordered by physical value; duplicate values stay distinct.
    pub fn descending_y_values(&self, item: &CalibrationItem) -> Option<Vec<(u32, f32)>> {
        let definition = self.tables.get(item.id())?;
        let y_definition = definition.axes[1].as_ref()?;
        if !matches!(
            y_definition,
            AxisDefinition::Load { .. } | AxisDefinition::Pressure { .. }
        ) {
            return None;
        }
        let mut axes = item.axes().iter().filter(|axis| axis.name() == "Y");
        let axis = axes.next()?;
        if axes.next().is_some()
            || axis.native_type() != y_definition.native_type()
            || axis.unit() != y_definition.native_unit()
            || axis.cells().is_empty()
        {
            return None;
        }
        let mut sites = HashSet::new();
        let mut values = Vec::with_capacity(axis.cells().len());
        for cell in axis.cells() {
            if cell.x() != 0
                || cell.z() != 0
                || cell.native_type() != axis.native_type()
                || cell.unit() != axis.unit()
                || !sites.insert(cell.y())
            {
                return None;
            }
            values.push((cell.y(), crate::number::parse(cell.original_text())?));
        }
        values.sort_by(|(a_site, a), (b_site, b)| {
            b.partial_cmp(a)
                .expect("finite headings")
                .then(a_site.cmp(b_site))
        });
        Some(values)
    }
    pub fn supports_item(&self, item: &CalibrationItem) -> bool {
        self.item_ids.contains(item.id())
    }
    pub(crate) fn supports_efficiency_tracking(&self, item: &CalibrationItem) -> bool {
        item.name() == "Engine.Efficiency.Value"
            && self.tables.get(item.id()).is_some_and(|definition| {
                matches!(definition.quantity, BodyQuantity::Percent)
                    && matches!(definition.axes[0], Some(AxisDefinition::Speed { .. }))
                    && matches!(
                        definition.axes[1],
                        Some(AxisDefinition::Pressure {
                            absolute: false,
                            ..
                        })
                    )
                    && matches!(
                        definition.axes[2],
                        Some(AxisDefinition::Pressure { absolute: true, .. })
                    )
            })
    }
    pub(crate) fn precise_axis_value(&self, cell: &CalibrationCell) -> Option<f64> {
        self.projection(cell)?
            .axis_value(f64::from(crate::number::parse(cell.original_text())?))
    }
    /// Original package/archive file path; callers must recheck its content before reuse.
    pub fn source_path(&self) -> Option<&Path> {
        self.package.source_path.as_deref()
    }
    pub fn source_hash(&self) -> &str {
        &self.package.source_hash
    }
    pub fn definition_hash(&self) -> &str {
        &self.package.definition_hash
    }
    pub fn firmware_id(&self) -> &str {
        &self.package.firmware_id
    }
    pub fn project_name(&self) -> &str {
        &self.package.project_name
    }
    pub fn calibration_hash(&self) -> &str {
        &self.calibration_hash
    }
    pub fn identity(&self) -> &str {
        &self.identity
    }
}

pub(crate) fn pressure_pa_to_kpa(value: f64) -> f64 {
    value / 1000.0
}

fn native_pressure_unit(unit: &str) -> Option<&'static str> {
    match unit {
        "Pa" => Some("Pa"),
        "dPa" => Some("dPa"),
        _ => None,
    }
}

fn eligible_pressure_cell(cell: &CalibrationCell) -> Option<&'static str> {
    (cell.native_type() == "f32" && crate::number::parse(cell.original_text()).is_some())
        .then(|| native_pressure_unit(cell.unit()))
        .flatten()
}

fn pressure_container_unit(unit: &str, cells: &[CalibrationCell]) -> Option<&'static str> {
    let unit = native_pressure_unit(unit)?;
    (!cells.is_empty()
        && cells
            .iter()
            .all(|cell| eligible_pressure_cell(cell) == Some(unit)))
    .then_some(unit)
}

pub(crate) fn precise_display_input(text: &str) -> Option<f64> {
    if !crate::number::syntax(text) {
        return None;
    }
    let value = text.parse::<f64>().ok()?;
    if !value.is_finite()
        || (value == 0.0
            && text
                .split(['e', 'E'])
                .next()?
                .bytes()
                .any(|byte| matches!(byte, b'1'..=b'9')))
    {
        return None;
    }
    Some(value)
}
fn body_native_text(
    native: f32,
    quantity: BodyQuantity,
    minimum: f32,
    maximum: f32,
) -> Result<String> {
    if native < minimum || native > maximum {
        return Err(fail(format!(
            "Value is outside the package native limits {minimum} to {maximum} {}",
            quantity.native_unit()
        )));
    }
    Ok(crate::number::canonical(native))
}
pub(crate) fn native_float(value: f64) -> Option<f32> {
    let native = value as f32;
    (value.is_finite() && native.is_finite() && !(native == 0.0 && value != 0.0)).then_some(native)
}
fn exact_ab_key(text: &str) -> Option<u32> {
    if !crate::number::syntax(text) {
        return None;
    }
    let negative = text.starts_with('-');
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (mantissa, exponent) = unsigned.split_once(['e', 'E']).unwrap_or((unsigned, "0"));
    let exponent = exponent.parse::<i32>().ok()?;
    let fractional = mantissa
        .split_once('.')
        .map_or(0, |(_, fraction)| fraction.len() as i32);
    let digits = mantissa.replace('.', "");
    let significant = digits.trim_start_matches('0');
    if significant.is_empty() {
        return Some(0);
    }
    if negative {
        return None;
    }
    let without_zeros = significant.trim_end_matches('0');
    let trailing = (significant.len() - without_zeros.len()) as i32;
    (without_zeros == "1" && exponent.checked_sub(fractional)?.checked_add(trailing)? == 0)
        .then_some(1)
}

/// Decode the sole bounded TuneConfig record, retaining its 12-byte native
/// header and original XML bytes for independent offline definition readers.
/// Identity agreement with other files is a separate consumer-owned check.
pub fn definition_record(bytes: &[u8]) -> Result<Vec<u8>> {
    decode_definition(&package_bytes(bytes)?)
}

/// Retain one original supported A2L record, including its twelve-byte Mo header.
/// This exposes declarations only; consumers own semantic and source binding.
pub fn a2l_record(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut records = decode_layers(&package_bytes(bytes)?)?
        .into_iter()
        .filter(|record| record.starts_with(b"Mo\0\0\x02\x01\0\x2d"));
    let record = records
        .next()
        .ok_or_else(|| fail("Package contains no supported A2L record"))?;
    if records.next().is_some() {
        return Err(fail("Package contains ambiguous A2L records"));
    }
    Ok(record)
}

pub(crate) fn package_bytes(bytes: &[u8]) -> Result<Vec<u8>> {
    if bytes.len() > MAX_INPUT {
        return Err(fail("Package input exceeds the 64 MiB limit"));
    }
    let package = if bytes.starts_with(PACKAGE_MAGIC) {
        validate_record(bytes, PACKAGE_MAGIC)?;
        bytes.to_vec()
    } else if bytes.starts_with(ARCHIVE_MAGIC) {
        let payload = archive_payload(bytes)?;
        // The observed archive carries one complete package as its final record.
        let mut candidates =
            payload
                .windows(PACKAGE_MAGIC.len())
                .enumerate()
                .filter_map(|(offset, value)| {
                    (value == PACKAGE_MAGIC
                        && validate_record(&payload[offset..], PACKAGE_MAGIC).is_ok())
                    .then_some(offset)
                });
        let offset = candidates
            .next()
            .ok_or_else(|| fail("Archive has no complete package record"))?;
        if candidates.next().is_some() {
            return Err(fail("Archive has ambiguous package records"));
        }
        payload[offset..].to_vec()
    } else {
        return Err(fail("Unsupported MoTeC package container"));
    };
    Ok(package)
}
pub(crate) fn archive_payload(bytes: &[u8]) -> Result<Vec<u8>> {
    if bytes.len() > MAX_INPUT {
        return Err(fail("Package input exceeds the 64 MiB limit"));
    }
    if !bytes.starts_with(ARCHIVE_MAGIC)
        || bytes.len() < 22
        || be_length(bytes, 12)? != bytes.len() - 16
    {
        return Err(fail("Invalid package-archive length"));
    }
    let declared = be_length(bytes, 16)?;
    if declared > MAX_PAYLOAD {
        return Err(fail("Package-archive output exceeds the 64 MiB limit"));
    }
    let payload = decode_zlib(&bytes[20..])?;
    if payload.len() != declared {
        return Err(fail(
            "Package-archive decoded length differs from its declaration",
        ));
    }
    validate_record(&payload, ARCHIVE_ROOT)?;
    Ok(payload)
}
fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn be_length(bytes: &[u8], offset: usize) -> Result<usize> {
    Ok(u32::from_be_bytes(
        bytes
            .get(offset..offset + 4)
            .ok_or_else(|| fail("Truncated MoTeC record"))?
            .try_into()
            .expect("four bytes"),
    ) as usize)
}
fn validate_record(bytes: &[u8], magic: &[u8]) -> Result<()> {
    if !bytes.starts_with(magic) || bytes.len() < 12 || be_length(bytes, 8)? != bytes.len() - 12 {
        return Err(fail("Unsupported or truncated MoTeC record length"));
    }
    Ok(())
}
fn validate_cell(cell: &CalibrationCell, native_type: &str, unit: &str) -> Result<()> {
    if cell.native_type() != native_type
        || cell.unit() != unit
        || crate::number::parse(cell.original_text()).is_none()
    {
        return Err(fail(
            "Timing cell metadata or finite native value does not match the package",
        ));
    }
    Ok(())
}
pub(crate) fn decode_zlib(input: &[u8]) -> Result<Vec<u8>> {
    let mut decoder = Decompress::new(true);
    let mut output = Vec::new();
    let mut cursor = 0;
    let mut buffer = [0u8; 8192];
    loop {
        let old_in = decoder.total_in();
        let old_out = decoder.total_out();
        let status = decoder
            .decompress(
                &input[cursor..],
                &mut buffer,
                if cursor == input.len() {
                    FlushDecompress::Finish
                } else {
                    FlushDecompress::None
                },
            )
            .map_err(|error| fail(format!("Invalid package zlib stream: {error}")))?;
        let consumed = (decoder.total_in() - old_in) as usize;
        let produced = (decoder.total_out() - old_out) as usize;
        cursor += consumed;
        if output.len() + produced > MAX_PAYLOAD {
            return Err(fail("Package zlib output exceeds the 64 MiB limit"));
        }
        output.extend_from_slice(&buffer[..produced]);
        if status == ZlibStatus::StreamEnd {
            if cursor != input.len() {
                return Err(fail("Unbound bytes follow the package zlib stream"));
            }
            return Ok(output);
        }
        if consumed == 0 && produced == 0 {
            return Err(fail("Truncated package zlib stream"));
        }
    }
}
pub(crate) fn decode_xz(input: &[u8]) -> Result<(usize, Vec<u8>)> {
    let mut decoder = XzStream::new_mem_limit(false, XZ_MEMORY_KIB);
    let mut cursor = 0;
    let mut output = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        let result = decoder
            .process(
                &input[cursor..],
                &mut buffer,
                if cursor == input.len() {
                    Action::Finish
                } else {
                    Action::Run
                },
            )
            .map_err(|error| {
                fail(format!(
                    "Invalid or over-memory-limit package XZ stream: {error}"
                ))
            })?;
        cursor += result.bytes_consumed;
        if output.len() + result.bytes_produced > MAX_LAYER {
            return Err(fail("Decoded package layer exceeds the 32 MiB limit"));
        }
        output.extend_from_slice(&buffer[..result.bytes_produced]);
        if result.status == Status::StreamEnd {
            if matches!(decoder.check_type(), None | Some(CheckType::None)) {
                return Err(fail("Package XZ stream has no integrity check"));
            }
            return Ok((cursor, output));
        }
        if result.bytes_consumed == 0 && result.bytes_produced == 0 {
            return Err(fail("Truncated package XZ stream"));
        }
    }
}
pub(crate) fn decode_layers(package: &[u8]) -> Result<Vec<Vec<u8>>> {
    let mut cursor = 12;
    let mut count = 0;
    let mut total = 0;
    let mut layers = Vec::new();
    while let Some(relative) = package[cursor..]
        .windows(XZ_MAGIC.len())
        .position(|bytes| bytes == XZ_MAGIC)
    {
        count += 1;
        if count > MAX_STREAMS {
            return Err(fail("Package contains more than 16 XZ streams"));
        }
        let offset = cursor + relative;
        let (consumed, decoded) = decode_xz(&package[offset..])?;
        total += decoded.len();
        if total > MAX_PAYLOAD {
            return Err(fail("Total decoded package layers exceed the 64 MiB limit"));
        }
        if decoded.len() < 12
            || !decoded.starts_with(b"Mo")
            || be_length(&decoded, 8)? != decoded.len() - 12
        {
            return Err(fail("Invalid decoded package-layer record"));
        }
        layers.push(decoded);
        cursor = offset + consumed;
    }
    Ok(layers)
}
/// What M1 Tune hands an ECU when it saves, as a package keeps it: the
/// one record holding a packed folder of `properties.bin` and
/// `cal_flags.bin`, byte for byte, with the serial number of the ECU it
/// was saved for when the properties give one. A package nobody has
/// saved a tune into has none.
///
/// The record is `Mo 00 00 02010006 <length>`, then `Mo 00 1f 01000004
/// <length>`, the unpacked size, and an XZ stream. On 2 Dec the 11,472
/// bytes M1 Tune was recorded writing to a real M130 at extension 0x20
/// were found whole in the archive it exported afterwards.
pub(crate) fn saved_file(package: &[u8]) -> Option<(Vec<u8>, Option<u32>)> {
    const LEAD: usize = 28;
    let mut found = None;
    let mut cursor = 12;
    for _ in 0..MAX_STREAMS {
        let Some(relative) = package.get(cursor..).and_then(|rest| {
            rest.windows(XZ_MAGIC.len())
                .position(|bytes| bytes == XZ_MAGIC)
        }) else {
            break;
        };
        let offset = cursor + relative;
        let Ok((consumed, decoded)) = decode_xz(&package[offset..]) else {
            break;
        };
        cursor = offset + consumed;
        let holds = |name: &[u8]| decoded.windows(name.len()).any(|bytes| bytes == name);
        if offset < LEAD
            || !decoded.starts_with(b"Mo\0\0\x01\0\0\x04")
            || !holds(b"properties.bin")
            || !holds(b"cal_flags.bin")
        {
            continue;
        }
        let lead = &package[offset - LEAD..offset];
        let number = |at: usize| be_length(lead, at).ok();
        if !lead.starts_with(b"Mo\0\0\x02\x01\0\x06")
            || &lead[12..20] != b"Mo\0\x1f\x01\0\0\x04"
            || number(8) != Some(consumed + 16)
            || number(20) != Some(consumed + 4)
            || number(24) != Some(decoded.len())
            || found.is_some()
        {
            // Not laid out as the one that was seen, or more than one:
            // nothing is offered.
            return None;
        }
        const SERIAL: &[u8] = b"device.serialnumMo\0\0\x01\x01\0\x08\0\0\0\x05\x02";
        let serial = decoded
            .windows(SERIAL.len())
            .position(|bytes| bytes == SERIAL)
            .and_then(|at| decoded.get(at + SERIAL.len()..at + SERIAL.len() + 4))
            .map(|four| u32::from_le_bytes(four.try_into().expect("four bytes")));
        found = Some((package[offset - LEAD..offset + consumed].to_vec(), serial));
    }
    found
}
pub(crate) fn decode_definition(package: &[u8]) -> Result<Vec<u8>> {
    let mut definitions = decode_layers(package)?
        .into_iter()
        .filter(|decoded| decoded.starts_with(DEFINITION_MAGIC));
    let definition = definitions
        .next()
        .ok_or_else(|| fail("Package contains no supported TuneConfig definition"))?;
    if definitions.next().is_some() {
        return Err(fail("Package contains ambiguous TuneConfig definitions"));
    }
    Ok(definition)
}
fn attr<'a, 'input>(node: Node<'a, 'input>, name: &str) -> Result<&'a str> {
    node.attribute(name)
        .filter(|value| !value.is_empty() && value.len() <= 1024)
        .ok_or_else(|| fail(format!("Missing or excessive package attribute {name}")))
}
fn one_child<'a, 'input>(node: Node<'a, 'input>, name: &str) -> Result<Node<'a, 'input>> {
    let mut matches = node
        .children()
        .filter(|child| child.is_element() && child.tag_name().name() == name);
    let value = matches
        .next()
        .ok_or_else(|| fail(format!("Missing package {name}")))?;
    if matches.next().is_some() {
        return Err(fail(format!("Ambiguous package {name}")));
    }
    Ok(value)
}
fn canonical(node: Node<'_, '_>) -> Result<String> {
    let mut names = Vec::new();
    for ancestor in node.ancestors().filter(|ancestor| {
        ancestor.is_element() && ancestor.tag_name().name().starts_with("BuiltIn.")
    }) {
        if let Some(name) = ancestor.attribute("Name") {
            if name.is_empty() || name.len() > 1024 {
                return Err(fail("Invalid package semantic name"));
            }
            names.push(name);
        }
    }
    names.reverse();
    let name = names.join(".");
    if name.len() > 4096 {
        return Err(fail("Package semantic path exceeds its limit"));
    }
    Ok(name)
}
fn value_metadata(
    properties: Node<'_, '_>,
    native_type: &str,
    native_unit: Option<&str>,
) -> Result<()> {
    let value = one_child(properties, "Value")?;
    if attr(value, "Type")? != native_type
        || value.attribute("Unit").unwrap_or("") != native_unit.unwrap_or("")
    {
        return Err(fail("Unsupported package native type/unit for timing"));
    }
    Ok(())
}
fn channel_precision(
    channel: Node<'_, '_>,
    native_unit: &str,
    display_unit: Option<&str>,
) -> Result<usize> {
    let properties = one_child(channel, "Properties")?;
    value_metadata(properties, "f32", Some(native_unit))?;
    let locale = one_child(properties, "DefaultLocale")?;
    if locale.attribute("DisplayUnit") != display_unit {
        return Err(fail("Unsupported package display-unit pair"));
    }
    let precision = attr(locale, "DisplayDPS")?
        .parse::<usize>()
        .map_err(|_| fail("Invalid display precision"))?;
    if precision > 6 {
        return Err(fail("Package display precision exceeds six decimal places"));
    }
    Ok(precision)
}
fn verified_ab_labels(root: Node<'_, '_>) -> Option<HashMap<u32, String>> {
    let table = one_child(root, "EnumTable").ok()?;
    let mut entries = table.children().filter(|node| {
        node.is_element() && node.tag_name().name() == "Enum" && node.attribute("ID") == Some("96")
    });
    let entry = entries.next()?;
    if entries.next().is_some()
        || entry.attribute("Name") != Some("AB Switch State")
        || entry.attribute("Default") != Some("A")
    {
        return None;
    }
    let mut labels = HashMap::new();
    for item in entry
        .children()
        .filter(|node| node.is_element() && node.tag_name().name() == "EnumItem")
    {
        let (key, name) = match (item.attribute("Name"), item.attribute("Value")) {
            (Some("A"), Some("0")) => (0, "A"),
            (Some("B"), Some("1")) => (1, "B"),
            _ => return None,
        };
        if labels.insert(key, name.into()).is_some() {
            return None;
        }
    }
    (labels.len() == 2).then_some(labels)
}
fn ab_channel_agrees(channel: Node<'_, '_>) -> bool {
    one_child(channel, "Properties")
        .and_then(|properties| one_child(properties, "Value"))
        .is_ok_and(|value| {
            value.attribute("Type") == Some("enum")
                && value.attribute("Unit").unwrap_or("").is_empty()
                && value.attribute("EnumID") == Some("96")
        })
}
fn parse_definition(bytes: &[u8], leave_out: bool) -> Result<ParsedDefinition> {
    let text = std::str::from_utf8(bytes).map_err(|_| fail("Package TuneConfig must be UTF-8"))?;
    let mut reader = quick_xml::Reader::from_str(text);
    let mut depth = 0usize;
    let mut count = 0usize;
    loop {
        use quick_xml::events::Event;
        match reader
            .read_event()
            .map_err(|error| fail(format!("Malformed package XML: {error}")))?
        {
            event @ (Event::Start(_) | Event::Empty(_)) => {
                count += 1;
                if count > 250_000 || depth >= 96 {
                    return Err(fail("Package XML exceeds nesting/element limits"));
                }
                if matches!(event, Event::Start(_)) {
                    depth += 1;
                }
            }
            Event::End(_) => {
                depth = depth.saturating_sub(1);
            }
            Event::DocType(_) => return Err(fail("Package XML DTD declarations are prohibited")),
            Event::Decl(declaration) => {
                if declaration
                    .version()
                    .map_err(|_| fail("Invalid package XML declaration"))?
                    .as_ref()
                    != "1.0"
                {
                    return Err(fail("Only package XML 1.0 is supported"));
                }
                if let Some(encoding) = declaration.encoding()
                    && !encoding
                        .map_err(|_| fail("Invalid package encoding"))?
                        .eq_ignore_ascii_case("utf-8")
                {
                    return Err(fail("Package TuneConfig must declare UTF-8"));
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    let xml = Document::parse_with_options(
        text,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: 750_001,
            entity_resolver: None,
        },
    )
    .map_err(|error| fail(format!("Invalid package XML: {error}")))?;
    let root = xml.root_element();
    if root.tag_name().name() != "TuneConfig"
        || root.tag_name().namespace().is_some()
        || xml
            .descendants()
            .filter(|node| node.is_element())
            .any(|node| {
                node.tag_name().namespace().is_some()
                    || node
                        .attributes()
                        .any(|attribute| attribute.namespace().is_some())
            })
    {
        return Err(fail("Unsupported package XML namespaces/root"));
    }
    if attr(root, "FileVersion")? != "104" {
        return Err(fail("Unsupported TuneConfig file version"));
    }
    let project = attr(one_child(root, "Project")?, "Name")?.to_owned();
    one_child(root, "System")?;
    let device = one_child(root, "Device")?;
    let mut tune_data = device
        .descendants()
        .filter(|node| node.is_element() && node.tag_name().name() == "TuneData");
    let data = tune_data
        .next()
        .ok_or_else(|| fail("Package has no TuneData identity"))?;
    if tune_data.next().is_some() {
        return Err(fail("Package has ambiguous TuneData identities"));
    }
    let firmware = attr(data, "FirmwareID")?;
    if firmware.len() != 32 || !firmware.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(fail("Invalid package firmware identity"));
    }
    let mut channels = HashMap::new();
    let mut ambiguous_channels = HashSet::new();
    let mut table_nodes = HashMap::new();
    for node in device.descendants().filter(|node| node.is_element()) {
        match node.tag_name().name() {
            "BuiltIn.Channel" => {
                let name = canonical(node)?;
                if ([SPEED, LOAD, MANIFOLD, AMBIENT, SWITCH, FUEL_SWITCH].contains(&name.as_str())
                    || TABLES
                        .iter()
                        .any(|table| name == format!("{}.Value", table.name)))
                    && channels.insert(name.clone(), node).is_some()
                {
                    ambiguous_channels.insert(name);
                }
            }
            "BuiltIn.Table" => {
                let name = canonical(node)?;
                if table_descriptor(&name).is_some() && table_nodes.insert(name, node).is_some() {
                    return Err(fail("Ambiguous package supported table identity"));
                }
            }
            _ => {}
        }
    }
    let required_channel = |semantic: &str| -> Result<Node<'_, '_>> {
        if ambiguous_channels.contains(semantic) {
            return Err(fail(format!(
                "Ambiguous package channel identity: {semantic}"
            )));
        }
        channels.get(semantic).copied().ok_or_else(|| {
            fail(format!(
                "Package has no required semantic channel: {semantic}"
            ))
        })
    };
    let ab_labels = verified_ab_labels(root);
    let mut tables = HashMap::new();
    // With `leave_out`, a table this firmware declares in a way not seen
    // before is left out here, not refused: the plugin then describes it
    // from the package's own declaration, as it does every table this
    // reader does not cover.
    let strictly = |name: &str, node: Node<'_, '_>| -> Result<TableDefinition> {
        let descriptor =
            table_descriptor(name).ok_or_else(|| fail("Unsupported table descriptor"))?;
        let quantity = descriptor.quantity;
        let properties = one_child(node, "Properties")?;
        let semantic = format!("{name}.Value");
        if attr(properties, "ItemValue")? != semantic {
            return Err(fail(
                "Supported table value semantic does not match its identity",
            ));
        }
        let output_precision = channel_precision(
            required_channel(&semantic)?,
            quantity.native_unit(),
            match quantity {
                BodyQuantity::Timing => Some("dBTDC"),
                BodyQuantity::Percent => Some("%"),
                BodyQuantity::Mixture => None,
            },
        )?;
        let label_precision = match quantity {
            BodyQuantity::Timing | BodyQuantity::Percent => 1,
            BodyQuantity::Mixture => 2,
        };
        if !matches!(quantity, BodyQuantity::Timing) && output_precision != label_precision {
            return Err(fail("Unsupported package fuel body precision"));
        }
        let body = one_child(properties, "Body")?;
        if attr(body, "ItemOutput")? != semantic {
            return Err(fail("Supported body output semantic does not match"));
        }
        value_metadata(body, "f32", Some(quantity.native_unit()))?;
        let mut validators = body.children().filter(|node| {
            node.is_element()
                && node.tag_name().name() == "Validator"
                && node.attribute("CLSID") == Some("MinMax")
        });
        let limits = validators
            .next()
            .ok_or_else(|| fail("Supported definition has no explicit native limits"))?;
        if validators.next().is_some() {
            return Err(fail("Supported definition has ambiguous native limits"));
        }
        let bound = |name| -> Result<f32> {
            let node = one_child(limits, name)?;
            if attr(node, "Enabled")? != "1" {
                return Err(fail("Native limits must be explicit and enabled"));
            }
            crate::number::parse(attr(node, "Value")?)
                .ok_or_else(|| fail("Native limits must be finite float32 values"))
        };
        let minimum = bound("Min")?;
        let maximum = bound("Max")?;
        if minimum > maximum {
            return Err(fail("Native minimum exceeds maximum"));
        }
        let mut axes = [None, None, None];
        let mut capacities = [1; 3];
        for (index, axis) in ["X", "Y", "Z"].into_iter().enumerate() {
            let Some(semantic) = descriptor.axes[index] else {
                if properties
                    .children()
                    .any(|child| child.is_element() && child.tag_name().name() == axis)
                {
                    return Err(fail("Package declares an unsupported extra table axis"));
                }
                continue;
            };
            let component = one_child(properties, axis)?;
            if attr(component, "ItemInput")? != semantic.name() {
                return Err(fail("Unsupported table axis semantic"));
            }
            let definition = match semantic {
                AxisSemantic::Speed => AxisDefinition::Speed {
                    precision: channel_precision(required_channel(SPEED)?, "deg/s", Some("rpm"))?,
                },
                AxisSemantic::Load => AxisDefinition::Load {
                    precision: channel_precision(required_channel(LOAD)?, "ratio", Some("%"))?,
                },
                AxisSemantic::Manifold => AxisDefinition::Pressure {
                    precision: channel_precision(required_channel(MANIFOLD)?, "Pa", Some("kPa"))?,
                    absolute: false,
                },
                AxisSemantic::Ambient => AxisDefinition::Pressure {
                    precision: channel_precision(required_channel(AMBIENT)?, "Pa", Some("kPa a"))?,
                    absolute: true,
                },
                AxisSemantic::IgnitionSwitch | AxisSemantic::FuelSwitch => {
                    let name = semantic.name();
                    let labels = channels
                        .get(name)
                        .filter(|channel| {
                            !ambiguous_channels.contains(name) && ab_channel_agrees(**channel)
                        })
                        .and(ab_labels.clone());
                    AxisDefinition::Switch { labels }
                }
            };
            value_metadata(
                component,
                definition.native_type(),
                Some(definition.native_unit()),
            )?;
            if matches!(definition, AxisDefinition::Switch { .. })
                && one_child(component, "Value")?.attribute("EnumID") != Some("96")
            {
                return Err(fail("Unsupported table switch EnumID"));
            }
            let capacity = attr(component, "MaxSites")?
                .parse::<u32>()
                .map_err(|_| fail("Invalid package axis capacity"))?;
            if capacity == 0 || capacity > 10_000 {
                return Err(fail("Package axis capacity exceeds supported limits"));
            }
            capacities[index] = capacity;
            axes[index] = Some(definition);
        }
        if capacities
            .iter()
            .try_fold(1u32, |product, &capacity| product.checked_mul(capacity))
            .is_none_or(|cells| cells > crate::MAX_CELLS as u32)
        {
            return Err(fail("Package table capacity exceeds the stored-cell limit"));
        }
        Ok(TableDefinition {
            capacities,
            minimum,
            maximum,
            quantity,
            label_precision,
            axes,
        })
    };
    for (name, node) in table_nodes {
        match strictly(&name, node) {
            Ok(table) => {
                tables.insert(name, table);
            }
            Err(_) if leave_out => {}
            Err(error) => return Err(error),
        }
    }
    if tables.is_empty() && !leave_out {
        return Err(fail("Package has no supported definitions"));
    }
    Ok(ParsedDefinition {
        project_name: project,
        firmware_id: firmware.to_ascii_uppercase(),
        tables,
        pressure_displays: pressure_preferences(device),
    })
}

// Optional display-reference metadata never widens access, bounds or table interpretation.
fn pressure_preferences(device: Node<'_, '_>) -> PressurePreferences {
    let mut named = HashMap::<String, Option<Node<'_, '_>>>::new();
    for node in device.descendants().filter(|node| {
        node.is_element()
            && node.tag_name().name().starts_with("BuiltIn.")
            && node.attribute("Name").is_some()
    }) {
        if let Ok(name) = canonical(node) {
            named
                .entry(name)
                .and_modify(|value| *value = None)
                .or_insert(Some(node));
        }
    }
    let mut result = HashMap::new();
    for (name, node) in &named {
        let Some(node) = *node else { continue };
        match node.tag_name().name() {
            "BuiltIn.Parameter" => {
                if let Some(preference) = pressure_preference(node) {
                    result.insert((name.clone(), "Parameter".into()), preference);
                }
            }
            "BuiltIn.Table" => {
                let Ok(properties) = one_child(node, "Properties") else {
                    continue;
                };
                for role in ["Body", "X", "Y", "Z"] {
                    let Some(preference) = (|| {
                        let part = one_child(properties, role).ok()?;
                        let native_unit = pressure_value_unit(part)?;
                        let semantic = part.attribute(if role == "Body" {
                            "ItemOutput"
                        } else {
                            "ItemInput"
                        })?;
                        let output = named.get(semantic).copied().flatten()?;
                        let preference = pressure_preference(output)?;
                        (preference.native_unit == native_unit).then_some(preference)
                    })() else {
                        continue;
                    };
                    result.insert((name.clone(), role.into()), preference);
                }
            }
            _ => {}
        }
    }
    result
}

fn pressure_value_unit(properties: Node<'_, '_>) -> Option<&'static str> {
    let value = one_child(properties, "Value").ok()?;
    (value.attribute("Type") == Some("f32")).then_some(())?;
    native_pressure_unit(value.attribute("Unit")?)
}

fn pressure_preference(node: Node<'_, '_>) -> Option<PressurePreference> {
    if !matches!(
        node.tag_name().name(),
        "BuiltIn.Parameter" | "BuiltIn.Channel"
    ) {
        return None;
    }
    let properties = one_child(node, "Properties").ok()?;
    let native_unit = pressure_value_unit(properties)?;
    let locale = one_child(properties, "DefaultLocale").ok()?;
    let display_unit = match (native_unit, locale.attribute("DisplayUnit")?) {
        ("Pa" | "dPa", "kPa") => "kPa",
        ("Pa", "kPa a") => "kPa a",
        ("dPa", "kPa g") => "kPa g",
        ("dPa", "dkPa") => "dkPa",
        _ => return None,
    };
    Some(PressurePreference {
        native_unit,
        display_unit,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[allow(dead_code)]
    mod synthetic {
        include!("../tests/support/synthetic_package.rs");
    }

    // Ambiguous heading identity must never become a guessed row order or slice label.
    #[test]
    fn presentation_queries_reject_duplicate_missing_and_invalid_heading_entries() {
        let document =
            CalibrationDocument::load(&synthetic::fuel_configuration(), "synthetic-headings")
                .unwrap();
        let profile = PackageUnits::from_bytes(synthetic::PACKAGE, "synthetic")
            .unwrap()
            .bind(&document)
            .unwrap();
        let item = document
            .items()
            .iter()
            .find(|item| item.name() == "Engine.Efficiency.Value")
            .unwrap();
        let mut duplicate_y = item.clone();
        duplicate_y.axes[1]
            .cells
            .push(item.axes[1].cells[0].clone());
        assert!(profile.descending_y_values(&duplicate_y).is_none());
        let mut missing_y = item.clone();
        missing_y.axes[1].cells.clear();
        assert!(profile.descending_y_values(&missing_y).is_none());
        let mut invalid_y = item.clone();
        invalid_y.axes[1].cells[0].original_text = "NaN".into();
        assert!(profile.descending_y_values(&invalid_y).is_none());
        let mut duplicate_z = item.clone();
        duplicate_z.axes[2]
            .cells
            .push(item.axes[2].cells[0].clone());
        assert!(profile.slice_label(&duplicate_z, 0).is_none());
        let mut invalid_z = item.clone();
        invalid_z.axes[2].cells[0].original_text = "NaN".into();
        assert!(profile.slice_label(&invalid_z, 0).is_none());
        let mut missing_z = item.clone();
        missing_z.axes[2].cells.clear();
        assert!(profile.slice_label(&missing_z, 0).is_none());
    }

    // Unsupported, missing or duplicate metadata must never silently select a sign/scale rule.
    #[test]
    fn package_metadata_requires_unique_exact_semantics_and_units() {
        let xml = synthetic::DEFINITION_XML;
        for malformed in [
            xml.replace("DisplayUnit=\"dBTDC\"","DisplayUnit=\"dATDC\""),
            xml.replace("DisplayUnit=\"rpm\"","DisplayUnit=\"Hz\""),
            xml.replace("ItemInput=\"Engine.Load.Normalised.Value\"","ItemInput=\"Other.Load.Value\""),
            xml.replace("MaxSites=\"2\"","MaxSites=\"0\""),
            xml.replace("DisplayDPS=\"1\"","DisplayDPS=\"100\""),
            xml.replace("<Min Enabled=\"1\" Value=\"-90\"/>","<Min Enabled=\"1\" Value=\"100\"/>"),
            xml.replace("<DefaultLocale DisplayUnit=\"dBTDC\" DisplayDPS=\"1\"/>","<DefaultLocale DisplayUnit=\"dBTDC\" DisplayDPS=\"1\"/><DefaultLocale DisplayUnit=\"dBTDC\" DisplayDPS=\"1\"/>"),
            xml.replace("<Project Name=\"Synthetic GPR\"/>","<Project Name=\"Synthetic GPR\"/><Project Name=\"Ambiguous\"/>"),
            xml.replace("00000000000000000000000000000001","invalid-firmware"),
        ] {assert!(parse_definition(malformed.as_bytes(), false).is_err(),"accepted unsupported metadata");}
    }

    // XML DTD/entity, version, namespace and resource limits are enforced before metadata use.
    #[test]
    fn package_xml_rejects_unsupported_and_excessive_inputs() {
        for malformed in [
            synthetic::DEFINITION_XML.replace("<?xml version=\"1.0\"?>", "<?xml version=\"1.1\"?>"),
            synthetic::DEFINITION_XML.replace("<TuneConfig ", "<TuneConfig xmlns=\"urn:foreign\" "),
            synthetic::DEFINITION_XML.replace("<TuneConfig ", "<!DOCTYPE TuneConfig><TuneConfig "),
            "<TuneConfig>".to_string()
                + &"<Nested>".repeat(100)
                + &"</Nested>".repeat(100)
                + "</TuneConfig>",
            "<TuneConfig>".to_string() + &"<Item/>".repeat(250_001) + "</TuneConfig>",
        ] {
            assert!(parse_definition(malformed.as_bytes(), false).is_err());
        }
    }
}
