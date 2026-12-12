//! Explicit, read-only tracking against stored Engine Efficiency coordinates.
use crate::{
    CalibrationDocument, CalibrationItem, CalibrationItemKind,
    log::{LogDocument, NumericValue, SourceValidity},
    package_units::{DisplayProfile, pressure_pa_to_kpa},
    unflagged_state,
};
use std::{
    collections::{HashMap, HashSet},
    fmt,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackingErrorKind {
    ProfileMismatch,
    MissingTable,
    InvalidAxis,
    InvalidSlice,
    MissingMapping,
    UnsupportedUnit,
    SourceMismatch,
    MissingSample,
    OutOfRange,
    AmbiguousHeading,
    MissingCell,
    ProtectedCell,
}

#[derive(Debug, Clone)]
pub struct TrackingError {
    kind: TrackingErrorKind,
    message: String,
}
impl TrackingError {
    pub fn kind(&self) -> TrackingErrorKind {
        self.kind
    }
}
impl fmt::Display for TrackingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.message.fmt(f)
    }
}
impl std::error::Error for TrackingError {}
fn error(kind: TrackingErrorKind, message: impl Into<String>) -> TrackingError {
    TrackingError {
        kind,
        message: message.into(),
    }
}

#[derive(Debug, Clone)]
pub struct LogChannelMapping {
    source_hash: String,
    rpm_channel_id: String,
    pressure_channel_id: String,
    rpm_index: usize,
    pressure_index: usize,
    pressure_in_pa: bool,
}
impl LogChannelMapping {
    /// The caller explicitly declares the selected pressure channel has the table's pressure reference.
    /// Units are scaled only; gauge/absolute reference conversion is never inferred.
    pub fn bind(
        log: &LogDocument,
        rpm_channel_id: &str,
        pressure_channel_id: &str,
    ) -> Result<Self, TrackingError> {
        if rpm_channel_id == pressure_channel_id {
            return Err(error(
                TrackingErrorKind::MissingMapping,
                "Choose distinct RPM and manifold-pressure log channels.",
            ));
        }
        let find = |id: &str| {
            log.channels()
                .iter()
                .position(|channel| channel.id() == id)
                .ok_or_else(|| {
                    error(
                        TrackingErrorKind::MissingMapping,
                        "The selected log channel does not exist in this source.",
                    )
                })
        };
        let rpm_index = find(rpm_channel_id)?;
        let pressure_index = find(pressure_channel_id)?;
        if log.channels()[rpm_index].unit() != "rpm" {
            return Err(error(
                TrackingErrorKind::UnsupportedUnit,
                "Tracking requires RPM channel units exactly rpm.",
            ));
        }
        let pressure_in_pa = match log.channels()[pressure_index].unit() {
            "Pa" => true,
            "kPa" => false,
            _ => {
                return Err(error(
                    TrackingErrorKind::UnsupportedUnit,
                    "Tracking requires manifold-pressure units exactly Pa or kPa and the same pressure reference as the table.",
                ));
            }
        };
        Ok(Self {
            source_hash: log.source_hash().into(),
            rpm_channel_id: rpm_channel_id.into(),
            pressure_channel_id: pressure_channel_id.into(),
            rpm_index,
            pressure_index,
            pressure_in_pa,
        })
    }
    pub fn source_hash(&self) -> &str {
        &self.source_hash
    }
    pub fn rpm_channel_id(&self) -> &str {
        &self.rpm_channel_id
    }
    pub fn pressure_channel_id(&self) -> &str {
        &self.pressure_channel_id
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrackedPoint {
    pub row: usize,
    pub rpm: f64,
    pub pressure_kpa: f64,
    pub cell_ids: Vec<String>,
    pub coordinates: Vec<[u32; 3]>,
}

#[derive(Debug, Clone)]
pub struct EfficiencyTracker {
    calibration_hash: String,
    profile_identity: String,
    table_id: String,
    z_site: u32,
    x: Vec<HeadingGroup>,
    y: Vec<HeadingGroup>,
    cells: HashMap<[u32; 2], StoredCell>,
}
#[derive(Debug, Clone)]
struct HeadingGroup {
    value: f64,
    sites: Vec<u32>,
}
#[derive(Debug, Clone)]
struct StoredCell {
    id: String,
    usable: bool,
}
impl EfficiencyTracker {
    pub fn prepare(
        document: &CalibrationDocument,
        profile: &DisplayProfile,
        z_site: u32,
    ) -> Result<Self, TrackingError> {
        if profile.calibration_hash() != document.source_hash() {
            return Err(error(
                TrackingErrorKind::ProfileMismatch,
                "The package profile belongs to another calibration source.",
            ));
        }
        let item = document
            .items()
            .iter()
            .find(|item| item.name() == "Engine.Efficiency.Value")
            .filter(|item| item.kind() == CalibrationItemKind::Table)
            .ok_or_else(|| {
                error(
                    TrackingErrorKind::MissingTable,
                    "Open a calibration containing Engine.Efficiency.Value.",
                )
            })?;
        if !profile.supports_item(item) || !profile.supports_efficiency_tracking(item) {
            return Err(error(
                TrackingErrorKind::ProfileMismatch,
                "The attached package does not verify the Engine Efficiency tracking axes.",
            ));
        }
        let x = prepare_axis(item, profile, "X", 0)?;
        let y = prepare_axis(item, profile, "Y", 1)?;
        let z = item
            .axes()
            .iter()
            .find(|axis| axis.name() == "Z")
            .ok_or_else(|| {
                error(
                    TrackingErrorKind::InvalidSlice,
                    "The selected table has no stored Z axis.",
                )
            })?;
        let mut headings = z
            .cells()
            .iter()
            .filter(|cell| cell.coordinates() == [0, 0, z_site]);
        let z_heading = headings.next().ok_or_else(|| {
            error(
                TrackingErrorKind::InvalidSlice,
                "Choose an existing stored Z site.",
            )
        })?;
        if headings.next().is_some()
            || !unflagged_state(z_heading.state())
            || profile.precise_axis_value(z_heading).is_none()
        {
            return Err(error(
                TrackingErrorKind::InvalidSlice,
                "The selected stored Z heading is ambiguous or unsupported.",
            ));
        }
        let cells: HashMap<_, _> = item
            .cells()
            .iter()
            .filter(|cell| cell.z() == z_site)
            .map(|cell| {
                (
                    [cell.x(), cell.y()],
                    StoredCell {
                        id: cell.id().into(),
                        usable: cell.is_editable(),
                    },
                )
            })
            .collect();
        if cells.is_empty() {
            return Err(error(
                TrackingErrorKind::InvalidSlice,
                "The selected stored Z site has no body cells.",
            ));
        }
        Ok(Self {
            calibration_hash: document.source_hash().into(),
            profile_identity: profile.identity().into(),
            table_id: item.id().into(),
            z_site,
            x,
            y,
            cells,
        })
    }
    pub fn calibration_hash(&self) -> &str {
        &self.calibration_hash
    }
    pub fn profile_identity(&self) -> &str {
        &self.profile_identity
    }
    pub fn table_id(&self) -> &str {
        &self.table_id
    }
    pub fn z_site(&self) -> u32 {
        self.z_site
    }
    /// Return exact stored bounding cells only; no active shape, interpolated value or correction is inferred.
    pub fn locate(
        &self,
        log: &LogDocument,
        mapping: &LogChannelMapping,
        row: usize,
    ) -> Result<TrackedPoint, TrackingError> {
        if mapping.source_hash != log.source_hash() {
            return Err(error(
                TrackingErrorKind::SourceMismatch,
                "The channel mapping belongs to another log source.",
            ));
        }
        let reading = |index: usize, id: &str| {
            let channel = log
                .channels()
                .get(index)
                .filter(|channel| channel.id() == id)
                .ok_or_else(|| {
                    error(
                        TrackingErrorKind::SourceMismatch,
                        "The mapped channel identity no longer matches this source.",
                    )
                })?;
            let sample = log.sample_index_at_row(index, row).ok_or_else(|| error(
                TrackingErrorKind::MissingSample,
                "The selected time has no exact stored RPM or manifold-pressure sample; no interpolation or held value is used.",
            ))?;
            if channel.validity_at(sample) == Some(SourceValidity::NativeInvalid) {
                return Err(error(
                    TrackingErrorKind::MissingSample,
                    "The selected RPM or manifold-pressure sample has an invalid native marker.",
                ));
            }
            match channel.numeric_at(sample) {
                Some(NumericValue::Finite(value)) if value.is_finite() => Ok(value),
                _ => Err(error(
                    TrackingErrorKind::MissingSample,
                    "The selected row has no finite RPM or manifold-pressure observation.",
                )),
            }
        };
        let rpm = reading(mapping.rpm_index, &mapping.rpm_channel_id)?;
        let pressure = reading(mapping.pressure_index, &mapping.pressure_channel_id)?;
        let pressure_kpa = if mapping.pressure_in_pa {
            pressure_pa_to_kpa(pressure)
        } else {
            pressure
        };
        if !pressure_kpa.is_finite() || (pressure_kpa == 0.0 && pressure != 0.0) {
            return Err(error(
                TrackingErrorKind::MissingSample,
                "The pressure observation cannot be represented in table units without losing its nonzero value.",
            ));
        }
        let xs = bound_sites(&self.x, rpm, "RPM")?;
        let ys = bound_sites(&self.y, pressure_kpa, "manifold pressure")?;
        let mut cell_ids = Vec::with_capacity(xs.len() * ys.len());
        let mut coordinates = Vec::with_capacity(xs.len() * ys.len());
        for &y in &ys {
            for &x in &xs {
                let cell = self.cells.get(&[x, y]).ok_or_else(|| error(TrackingErrorKind::MissingCell, "A stored bounding body cell is missing; no complete operating point is available."))?;
                if !cell.usable {
                    return Err(error(
                        TrackingErrorKind::ProtectedCell,
                        "A stored bounding body cell is protected or unsupported; no operating point is inferred.",
                    ));
                }
                cell_ids.push(cell.id.clone());
                coordinates.push([x, y, self.z_site]);
            }
        }
        Ok(TrackedPoint {
            row,
            rpm,
            pressure_kpa,
            cell_ids,
            coordinates,
        })
    }
}

fn prepare_axis(
    item: &CalibrationItem,
    profile: &DisplayProfile,
    name: &str,
    dimension: usize,
) -> Result<Vec<HeadingGroup>, TrackingError> {
    let mut axes = item.axes().iter().filter(|axis| axis.name() == name);
    let axis = axes.next().ok_or_else(|| {
        error(
            TrackingErrorKind::InvalidAxis,
            format!("The table has no stored {name} headings."),
        )
    })?;
    if axes.next().is_some() || axis.cells().is_empty() {
        return Err(error(
            TrackingErrorKind::InvalidAxis,
            format!("Stored {name} headings are missing or ambiguous."),
        ));
    }
    let mut sites = HashSet::new();
    let mut headings = Vec::with_capacity(axis.cells().len());
    for cell in axis.cells() {
        let coordinates = cell.coordinates();
        if coordinates
            .iter()
            .enumerate()
            .any(|(index, &site)| index != dimension && site != 0)
            || !sites.insert(coordinates[dimension])
            || !unflagged_state(cell.state())
        {
            return Err(error(
                TrackingErrorKind::InvalidAxis,
                format!("Stored {name} headings have unsupported coordinates or State."),
            ));
        }
        let value = profile
            .precise_axis_value(cell)
            .filter(|value| value.is_finite())
            .ok_or_else(|| {
                error(
                    TrackingErrorKind::InvalidAxis,
                    format!(
                        "Stored {name} headings are not finite package-defined physical values."
                    ),
                )
            })?;
        headings.push((value, coordinates[dimension]));
    }
    headings.sort_by(|(left, left_site), (right, right_site)| {
        left.total_cmp(right).then(left_site.cmp(right_site))
    });
    let mut groups: Vec<HeadingGroup> = Vec::with_capacity(headings.len());
    for (value, site) in headings {
        if let Some(last) = groups.last_mut().filter(|last| last.value == value) {
            last.sites.push(site);
        } else {
            groups.push(HeadingGroup {
                value,
                sites: vec![site],
            });
        }
    }
    Ok(groups)
}

fn bound_sites(groups: &[HeadingGroup], value: f64, name: &str) -> Result<Vec<u32>, TrackingError> {
    if groups.is_empty() || value < groups[0].value || value > groups[groups.len() - 1].value {
        return Err(error(
            TrackingErrorKind::OutOfRange,
            format!("The {name} observation lies outside the stored table headings."),
        ));
    }
    let insertion = groups.partition_point(|group| group.value < value);
    let selected = if insertion < groups.len() && groups[insertion].value == value {
        &groups[insertion..=insertion]
    } else {
        &groups[insertion - 1..=insertion]
    };
    selected.iter().map(|group| {
        if group.sites.len() != 1 {
            return Err(error(TrackingErrorKind::AmbiguousHeading, format!("The {name} point touches duplicate stored headings; active sites cannot be inferred.")));
        }
        Ok(group.sites[0])
    }).collect()
}
