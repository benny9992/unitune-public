//! Immutable source-located A2L declarations. Addresses and conversions are metadata only.
use serde::Serialize;
use std::{collections::BTreeMap, sync::Arc};
mod parser;
#[derive(Debug, Clone, Serialize)]
pub struct A2lSource {
    pub record_sha256: String,
    pub byte_offset: usize,
    pub byte_length: usize,
    pub line: usize,
}
#[derive(Debug, Clone, Serialize)]
pub struct A2lInteger {
    pub literal: String,
    pub decimal: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct A2lAttribute {
    pub keyword: String,
    pub arguments: Vec<String>,
    pub source: A2lSource,
}
#[derive(Debug, Clone, Serialize)]
pub struct A2lHeader {
    pub version_major: String,
    pub version_minor: String,
    pub project_identifier: String,
    pub module_identifier: String,
    pub byte_order: String,
    pub byte_order_declarations: Vec<A2lSource>,
    pub source: A2lSource,
}
#[derive(Debug, Clone, Serialize)]
pub struct AxisStorage {
    pub axis: String,
    pub data_type: String,
    pub source: A2lSource,
}
#[derive(Debug, Clone, Serialize)]
pub struct RecordLayout {
    pub name: String,
    pub function_value_data_type: Option<String>,
    pub axis_storage: Vec<AxisStorage>,
    pub fields: Vec<A2lAttribute>,
    pub source: A2lSource,
}
#[derive(Debug, Clone, Serialize)]
pub struct ConversionTable {
    pub name: String,
    pub description: String,
    pub table_kind: String,
    pub conversion_type: String,
    pub declared_pair_count: A2lInteger,
    pub payload: Vec<Vec<String>>,
    pub attributes: Vec<A2lAttribute>,
    pub source: A2lSource,
}
#[derive(Debug, Clone, Serialize)]
pub struct ConversionMethod {
    pub name: String,
    pub description: String,
    pub conversion_type: String,
    pub format: String,
    pub unit: Option<String>,
    pub table_reference: Option<String>,
    pub attributes: Vec<A2lAttribute>,
    pub source: A2lSource,
}
#[derive(Debug, Clone, Serialize)]
pub struct Unit {
    pub name: String,
    pub description: String,
    pub display: String,
    pub unit_type: String,
    pub reference_unit: Option<String>,
    pub attributes: Vec<A2lAttribute>,
    pub source: A2lSource,
}
#[derive(Debug, Clone, Serialize)]
pub struct Measurement {
    pub name: String,
    pub description: String,
    pub data_type: String,
    pub conversion_method: Option<String>,
    pub unit: Option<String>,
    pub resolution: String,
    pub accuracy: String,
    pub lower_limit: String,
    pub upper_limit: String,
    pub ecu_address: Option<A2lInteger>,
    pub attributes: Vec<A2lAttribute>,
    pub source: A2lSource,
}
#[derive(Debug, Clone, Serialize)]
pub struct AxisPoints {
    pub name: String,
    pub description: String,
    pub address: A2lInteger,
    pub input_quantity: Option<String>,
    pub record_layout: String,
    pub stored_data_type: Option<String>,
    pub max_difference: String,
    pub conversion_method: Option<String>,
    pub unit: Option<String>,
    pub max_axis_points: A2lInteger,
    pub lower_limit: String,
    pub upper_limit: String,
    pub attributes: Vec<A2lAttribute>,
    pub source: A2lSource,
}
#[derive(Debug, Clone, Serialize)]
pub struct AxisDescriptor {
    pub axis_type: String,
    pub input_quantity: Option<String>,
    pub conversion_method: Option<String>,
    pub unit: Option<String>,
    pub max_axis_points: A2lInteger,
    pub lower_limit: String,
    pub upper_limit: String,
    pub axis_points_reference: Option<String>,
    pub axis_points_reference_status: String,
    pub attributes: Vec<A2lAttribute>,
    pub source: A2lSource,
}
#[derive(Debug, Clone, Serialize)]
pub struct Calibration {
    pub name: String,
    pub description: String,
    pub characteristic_type: String,
    pub address: A2lInteger,
    pub record_layout: String,
    pub stored_data_type: Option<String>,
    pub max_difference: String,
    pub conversion_method: Option<String>,
    pub unit: Option<String>,
    pub lower_limit: String,
    pub upper_limit: String,
    pub matrix_dimensions: Vec<A2lInteger>,
    pub axes: Vec<AxisDescriptor>,
    pub attributes: Vec<A2lAttribute>,
    pub nested_extension_kinds: Vec<String>,
    pub source: A2lSource,
}
#[derive(Debug, Clone, Serialize)]
pub struct A2lSummary {
    pub contract: String,
    pub record_sha256: String,
    pub record_bytes: usize,
    pub definition_sha256: Option<String>,
    pub locale: String,
    pub header: A2lHeader,
    pub measurements: usize,
    pub calibrations: usize,
    pub axis_points: usize,
    pub conversion_methods: usize,
    pub conversion_tables: usize,
    pub record_layouts: usize,
    pub units: usize,
    pub unresolved_axis_point_references: Vec<String>,
    pub opaque_block_kinds: BTreeMap<String, usize>,
    pub tuning_authority: bool,
    pub scope: String,
}
pub struct A2lCatalog {
    record: Arc<[u8]>,
    summary: A2lSummary,
    measurements: Vec<Measurement>,
    calibrations: Vec<Calibration>,
    axis_points: Vec<AxisPoints>,
    conversion_methods: Vec<ConversionMethod>,
    conversion_tables: Vec<ConversionTable>,
    record_layouts: Vec<RecordLayout>,
    units: Vec<Unit>,
    measurement_order: Vec<usize>,
}
impl A2lCatalog {
    pub fn from_definition_with(
        record: &[u8],
        definition: &super::system::SystemDefinition,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, String> {
        let locale = definition
            .locale()
            .ok_or("A2L_LOCALE: Validated definition has no literal Locale declaration")?;
        let mut catalog = Self::from_record_with(record, locale, cancelled)?;
        catalog.summary.definition_sha256 = Some(definition.sha256().into());
        Ok(catalog)
    }
    pub fn from_record_with(
        record: &[u8],
        locale: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, String> {
        parser::read(record, locale, cancelled)
    }
    pub fn source_bytes(&self) -> &[u8] {
        &self.record
    }
    pub fn summary(&self) -> &A2lSummary {
        &self.summary
    }
    pub fn measurements(&self) -> &[Measurement] {
        &self.measurements
    }
    pub fn measurement(&self, name: &str) -> Option<&Measurement> {
        let found = self
            .measurement_order
            .binary_search_by(|i| self.measurements[*i].name.as_str().cmp(name))
            .ok()?;
        self.measurements.get(self.measurement_order[found])
    }
    pub fn calibrations(&self) -> &[Calibration] {
        &self.calibrations
    }
    pub fn axis_points(&self) -> &[AxisPoints] {
        &self.axis_points
    }
    pub fn conversion_methods(&self) -> &[ConversionMethod] {
        &self.conversion_methods
    }
    pub fn conversion_tables(&self) -> &[ConversionTable] {
        &self.conversion_tables
    }
    pub fn record_layouts(&self) -> &[RecordLayout] {
        &self.record_layouts
    }
    pub fn units(&self) -> &[Unit] {
        &self.units
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::source_status::inputs::fixture;
    pub(crate) const SYNTHETIC: &str = r#"ASAP2_VERSION 1 71
/begin PROJECT SYNTHETIC "Synthetic declaration fixture"
 /begin MODULE SYNTHETIC_MODULE "No ECU"
  /begin MOD_COMMON "" BYTE_ORDER MSB_FIRST /end MOD_COMMON
  /begin RECORD_LAYOUT F32_LAYOUT
   FNC_VALUES 1 FLOAT32_IEEE ROW_DIR DIRECT
   AXIS_PTS_X 1 FLOAT32_IEEE INDEX_INCR DIRECT
  /end RECORD_LAYOUT
  /begin COMPU_METHOD SPEED_UNITS "" IDENTICAL "%9.9" "deg/s" /end COMPU_METHOD
  /begin MEASUREMENT Engine.Speed "Synthetic rpm authority remains separate" FLOAT32_IEEE SPEED_UNITS 1 .01 -1e300 1e300
   ECU_ADDRESS 0x10000000000000001
  /end MEASUREMENT
  /begin AXIS_PTS SPEED_AXIS "" 0x20 Engine.Speed F32_LAYOUT 0 SPEED_UNITS 2 0 100
  /end AXIS_PTS
  /begin CHARACTERISTIC SYNTHETIC_TABLE "" CURVE 0x30 F32_LAYOUT 0 NO_COMPU_METHOD 0 2
   MATRIX_DIM 2
   /begin AXIS_DESCR COM_AXIS Engine.Speed SPEED_UNITS 2 0 100
    AXIS_PTS_REF SPEED_AXIS
   /end AXIS_DESCR
  /end CHARACTERISTIC
 /end MODULE
/end PROJECT
"#;
    #[test]
    fn native_catalog_retains_original_record_exact_numeric_literals_references_and_offsets() {
        let record = fixture::record(0x201, 0x2d, SYNTHETIC.as_bytes());
        let catalog = A2lCatalog::from_record_with(&record, "C", &|| false).unwrap();
        assert_eq!(catalog.source_bytes(), record);
        assert_eq!(catalog.summary().header.byte_order, "MSB_FIRST");
        assert_eq!(catalog.measurements().len(), 1);
        assert_eq!(catalog.calibrations().len(), 1);
        let channel = &catalog.measurements()[0];
        assert_eq!(channel.unit.as_deref(), Some("deg/s"));
        assert_eq!(channel.lower_limit, "-1e300");
        assert_eq!(
            channel.ecu_address.as_ref().unwrap().decimal,
            "18446744073709551617"
        );
        assert_eq!(
            &record[channel.source.byte_offset
                ..channel.source.byte_offset + channel.source.byte_length],
            b"Engine.Speed"
        );
        let calibration = &catalog.calibrations()[0];
        assert_eq!(
            calibration.stored_data_type.as_deref(),
            Some("FLOAT32_IEEE")
        );
        assert_eq!(
            calibration.axes[0].axis_points_reference_status,
            "resolved_a2l"
        );
        assert!(!catalog.summary().tuning_authority);
    }
    fn parse(text: &str) -> Result<A2lCatalog, String> {
        A2lCatalog::from_record_with(&fixture::record(0x201, 0x2d, text.as_bytes()), "C", &|| {
            false
        })
    }
    #[test]
    fn malformed_ambiguous_and_missing_declarations_fail_closed_but_absent_axis_reference_is_reported()
     {
        for (text,code) in [
            (SYNTHETIC.replace("/end MODULE","/end PROJECT"),"A2L_BLOCK_MISMATCH"),
            (SYNTHETIC.replace("/end PROJECT",""),"A2L_BLOCK_UNCLOSED"),
            (SYNTHETIC.replace("ASAP2_VERSION 1 71","ASAP2_VERSION 1 71 ASAP2_VERSION 1 71"),"A2L_DUPLICATE_FIELD"),
            (SYNTHETIC.replace("BYTE_ORDER MSB_FIRST","BYTE_ORDER MSB_FIRST\n BYTE_ORDER MSB_LAST"),"A2L_BYTE_ORDER_CONFLICT"),
            (SYNTHETIC.replace("FLOAT32_IEEE SPEED_UNITS","FLOAT128 SPEED_UNITS"),"A2L_DATA_TYPE"),
            (SYNTHETIC.replace("0x10000000000000001","-1"),"A2L_INTEGER"),
            (SYNTHETIC.replace("1 .01 -1e300","1 NaN -1e300"),"A2L_NUMBER"),
            (SYNTHETIC.replace("SPEED_UNITS 1 .01","MISSING 1 .01"),"A2L_REFERENCE_MISSING"),
            (SYNTHETIC.replace("MATRIX_DIM 2","MATRIX_DIM 2\n MATRIX_DIM 3"),"A2L_ATTRIBUTE_DUPLICATE"),
            (SYNTHETIC.replace("MATRIX_DIM 2","MATRIX_DIM 0"),"A2L_INTEGER"),
            (SYNTHETIC.replace("/end MODULE","/begin MEASUREMENT Engine.Speed \"\" UBYTE NO_COMPU_METHOD 1 0 0 255 /end MEASUREMENT\n/end MODULE"),"A2L_DUPLICATE_DEFINITION"),
        ] {assert!(parse(&text).err().unwrap().starts_with(code),"Expected {code}");}
        let catalog =
            parse(&SYNTHETIC.replace("AXIS_PTS_REF SPEED_AXIS", "AXIS_PTS_REF ABSENT_AXIS"))
                .unwrap();
        assert_eq!(
            catalog.summary().unresolved_axis_point_references,
            ["ABSENT_AXIS"]
        );
        assert_eq!(
            catalog.calibrations()[0].axes[0].axis_points_reference_status,
            "unresolved_in_a2l"
        );
        let repeated = parse(&SYNTHETIC.replace(
            "BYTE_ORDER MSB_FIRST",
            "BYTE_ORDER MSB_FIRST\n BYTE_ORDER MSB_FIRST",
        ))
        .unwrap();
        assert_eq!(repeated.summary().header.byte_order_declarations.len(), 2);
        assert!(
            parse(&(SYNTHETIC.to_owned() + "/* unclosed"))
                .err()
                .unwrap()
                .starts_with("A2L_COMMENT")
        );
        assert!(
            parse(&(SYNTHETIC.to_owned() + "\"unclosed"))
                .err()
                .unwrap()
                .starts_with("A2L_QUOTE")
        );
    }
    #[test]
    fn conversion_payloads_cp1252_unknown_units_and_original_definition_binding_are_explicit() {
        let tables = r#"/begin COMPU_VTAB_RANGE LABELS "Synthetic labels" TAB_VERB 2
         -1 0 "off" 1 100 "on"
         DEFAULT_VALUE "unknown"
        /end COMPU_VTAB_RANGE
        /begin UNIT BASE "" "rpm" DERIVED /end UNIT
        /begin UNIT DERIVED "" "rpm" DERIVED
         REF_UNIT BASE
        /end UNIT
        "#;
        let text = SYNTHETIC
            .replace(
                "/begin COMPU_METHOD SPEED_UNITS",
                &(tables.to_owned() + "/begin COMPU_METHOD SPEED_UNITS"),
            )
            .replace(
                "\"deg/s\" /end COMPU_METHOD",
                "\"deg/s\"\n COMPU_TAB_REF LABELS\n/end COMPU_METHOD",
            );
        let catalog = parse(&text).unwrap();
        assert_eq!(
            catalog.conversion_tables()[0].payload[0],
            ["-1", "0", "off"]
        );
        assert_eq!(catalog.units()[1].reference_unit.as_deref(), Some("BASE"));
        let no_unit = parse(&SYNTHETIC.replace("\"deg/s\"", "\"\"")).unwrap();
        assert!(no_unit.measurements()[0].unit.is_none());
        let mut bytes = SYNTHETIC.as_bytes().to_vec();
        let at = bytes
            .windows(b"No ECU".len())
            .position(|v| v == b"No ECU")
            .unwrap();
        // Non-ASCII is tested in a retained description, rather than a skipped module description.
        let _ = at;
        let at = bytes
            .windows(b"Synthetic rpm".len())
            .position(|v| v == b"Synthetic rpm")
            .unwrap();
        bytes[at] = 0x80;
        let record = fixture::record(0x201, 0x2d, &bytes);
        assert!(
            A2lCatalog::from_record_with(&record, "C", &|| false)
                .err()
                .unwrap()
                .starts_with("A2L_ENCODING")
        );
        let catalog = A2lCatalog::from_record_with(&record, "English_1252", &|| false).unwrap();
        assert!(catalog.measurements()[0].description.starts_with('€'));
        bytes[at] = 0x81;
        assert!(
            A2lCatalog::from_record_with(
                &fixture::record(0x201, 0x2d, &bytes),
                "English_1252",
                &|| false
            )
            .err()
            .unwrap()
            .starts_with("A2L_ENCODING")
        );
        let definition = super::super::system::SystemDefinition::from_record_with(
            &fixture::record(0x201, 0x2c, fixture::definition().as_bytes()),
            &|| false,
        )
        .unwrap();
        let original = fixture::record(0x201, 0x2d, SYNTHETIC.as_bytes());
        let catalog = A2lCatalog::from_definition_with(&original, &definition, &|| false).unwrap();
        assert_eq!(
            catalog.summary().definition_sha256.as_deref(),
            Some(definition.sha256())
        );
    }
    #[test]
    fn cancellation_record_lengths_and_resolved_unit_amplification_have_explicit_bounds() {
        let mut record = fixture::record(0x201, 0x2d, SYNTHETIC.as_bytes());
        assert!(
            A2lCatalog::from_record_with(&record, "C", &|| true)
                .err()
                .unwrap()
                .starts_with("A2L_CANCELLED")
        );
        record.push(0);
        assert!(
            A2lCatalog::from_record_with(&record, "C", &|| false)
                .err()
                .unwrap()
                .starts_with("A2L_RECORD")
        );
        let unit = "S".repeat(1024 * 1024);
        let mut text = format!(
            "ASAP2_VERSION 1 71\n/begin PROJECT SYNTHETIC \"\"\n/begin MODULE SYNTHETIC \"\"\nBYTE_ORDER MSB_FIRST\n/begin COMPU_METHOD HUGE \"\" IDENTICAL \"%9\" \"{unit}\" /end COMPU_METHOD\n"
        );
        for i in 0..70 {
            text.push_str(&format!(
                "/begin MEASUREMENT SYNTHETIC_{i} \"\" UBYTE HUGE 1 0 0 255 /end MEASUREMENT\n"
            ));
        }
        text.push_str("/end MODULE\n/end PROJECT\n");
        assert!(parse(&text).err().unwrap().starts_with("A2L_CATALOG_LIMIT"));
    }
}
