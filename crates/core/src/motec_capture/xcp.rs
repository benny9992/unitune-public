//! Exact reviewed package declarations for M1 XCP. A catalog alone is not a capture or tuning authority.
use super::{CaptureError, error};
use crate::source_status::{a2l::A2lCatalog, system::SystemDefinition};
use serde::Serialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};
mod catalog;
mod decode;
mod time;
pub mod tuning;
pub use decode::{
    XcpChannel, XcpDaqMode, XcpDecodeSummary, XcpDecodedCapture, XcpObservation, XcpSession,
    XcpValidity,
};
pub use time::PacketTime;
pub const REVIEWED_FIRMWARE_ID: &str = "7DDB9A004EE5824DAB0DB07DF00D7D31";
pub const TRANSPORT_PROFILE: &str = "gpr-m130-01.11.0203-xcp-udp-v1";
pub const DTO_LAYOUT: &str = "motec-daq-u16be-cycle-u8-timestamp-u32be-v1";
pub const MAX_XCP_CATALOG_ROWS: usize = 100_000;
pub const MAX_XCP_CATALOG_BYTES: usize = 16 * 1024 * 1024;
#[derive(Debug, Clone, Serialize)]
pub struct XcpIdentity {
    pub project: String,
    pub firmware_id: String,
    /// Whether this is the one firmware whose live channels have been
    /// checked against a real ECU's data. Not part of what is written out.
    #[serde(skip)]
    pub reviewed: bool,
    pub system_version: BTreeMap<String, Value>,
    pub target: BTreeMap<String, Value>,
    pub firmware_version: &'static str,
    pub firmware_version_source: &'static str,
    pub transport_profile: &'static str,
}
#[derive(Debug, Clone, Serialize)]
pub struct XcpEvent {
    pub index: u16,
    pub event_id: String,
    pub display_id: String,
    pub period_seconds: f64,
    pub rate_hz: f64,
}
#[derive(Debug, Clone, Serialize)]
pub struct XcpEnumValue {
    pub value: i64,
    pub name: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct XcpEnum {
    pub id: u32,
    pub namespace: String,
    pub name: String,
    pub default: String,
    pub values: Vec<XcpEnumValue>,
}
#[derive(Debug, Clone, Serialize)]
pub struct XcpCandidate {
    pub source_path: String,
    pub item_value: Option<String>,
    pub semantic_type: String,
    pub storage_bytes: Option<usize>,
    pub raw_unit: String,
    pub display_unit: String,
    pub display_dps: Option<i64>,
    pub enum_id: Option<u32>,
    pub update_event_id: Option<String>,
    pub default_log_event_id: Option<String>,
}
#[derive(Debug, Clone, Serialize)]
pub struct XcpAddress {
    pub base: u8,
    pub offset: u32,
    pub candidates: Vec<XcpCandidate>,
}
#[derive(Clone)]
pub struct XcpCatalog {
    package_sha256: String,
    definition: Arc<SystemDefinition>,
    a2l: Arc<A2lCatalog>,
    identity: XcpIdentity,
    events: Arc<[XcpEvent]>,
    enums: BTreeMap<u32, XcpEnum>,
    entries: Arc<[XcpAddress]>,
    projection_sha256: String,
}
impl XcpCatalog {
    pub fn from_package_with(
        bytes: &[u8],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, CaptureError> {
        check(cancelled)?;
        let definition = crate::package_units::definition_record(bytes)
            .map_err(|e| error("PCAP_PACKAGE_CATALOG_INVALID", e.to_string()))?;
        check(cancelled)?;
        let a2l = crate::package_units::a2l_record(bytes)
            .map_err(|e| error("PCAP_PACKAGE_CATALOG_INVALID", e.to_string()))?;
        check(cancelled)?;
        Self::from_records(
            crate::offline_file::hash(bytes),
            &definition,
            &a2l,
            cancelled,
        )
    }
    /// As `from_package_with`, but a package of a firmware that has not
    /// been reviewed is read as it describes itself, not refused.
    /// `identity().reviewed` says which it was.
    pub fn from_any_package_with(
        bytes: &[u8],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, CaptureError> {
        check(cancelled)?;
        let definition = crate::package_units::definition_record(bytes)
            .map_err(|e| error("PCAP_PACKAGE_CATALOG_INVALID", e.to_string()))?;
        check(cancelled)?;
        let a2l = crate::package_units::a2l_record(bytes)
            .map_err(|e| error("PCAP_PACKAGE_CATALOG_INVALID", e.to_string()))?;
        check(cancelled)?;
        catalog::read(
            crate::offline_file::hash(bytes),
            &definition,
            &a2l,
            cancelled,
            true,
        )
    }
    fn from_records(
        package_sha256: String,
        definition: &[u8],
        a2l: &[u8],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, CaptureError> {
        catalog::read(package_sha256, definition, a2l, cancelled, false)
    }
    pub fn package_sha256(&self) -> &str {
        &self.package_sha256
    }
    pub fn definition(&self) -> &SystemDefinition {
        &self.definition
    }
    pub fn a2l(&self) -> &A2lCatalog {
        &self.a2l
    }
    pub fn identity(&self) -> &XcpIdentity {
        &self.identity
    }
    pub fn events(&self) -> &[XcpEvent] {
        &self.events
    }
    pub fn enums(&self) -> &BTreeMap<u32, XcpEnum> {
        &self.enums
    }
    pub fn entries(&self) -> &[XcpAddress] {
        &self.entries
    }
    pub fn projection_sha256(&self) -> &str {
        &self.projection_sha256
    }
    pub fn catalog_projection(&self) -> Value {
        json!(self.entries.as_ref())
    }
    pub fn transport(&self) -> Value {
        json!({"kind":"xcp-on-ethernet-udp","service_ports":[5555],"address_granularity_bytes":4,"dto_layout":DTO_LAYOUT,"value_byte_order":"big","command_byte_order":"big","header_length_byte_order":"little","header_counter_byte_order":"big","authority_role":"reviewed-firmware-transport-and-selected-package-catalog"})
    }
}
fn check(cancelled: &dyn Fn() -> bool) -> Result<(), CaptureError> {
    if cancelled() {
        Err(error(
            "PCAP_CANCELLED",
            "PCAP catalog construction was cancelled.",
        ))
    } else {
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn record(kind: u16, text: &str) -> Vec<u8> {
        let mut bytes = b"Mo\0\0\x02\x01".to_vec();
        bytes.extend(kind.to_be_bytes());
        bytes.extend((text.len() as u32).to_be_bytes());
        bytes.extend(text.as_bytes());
        bytes
    }
    pub(super) fn definition() -> String {
        format!(
            r#"<TuneConfig Locale="C"><Project Name="GPR (M130)"/><System VersionMajor="1" VersionMinor="4" VersionRevision="0" Build="0105"><TargetModel ID="ecu60" DisplayID="M130" Board="4"><Events><Event Index="2" ID="SYNTHETIC_100Hz" Period="0.01"/></Events></TargetModel></System><EnumTable Namespace="Synthetic"><Enum ID="7" Name="SyntheticState" Default="Disabled"><EnumItem Value="0" Name="Disabled"/><EnumItem Value="1" Name="Active"/></Enum></EnumTable><Device><TuneData FirmwareID="{REVIEWED_FIRMWARE_ID}"/><Items><Synthetic.Group Name="Engine"><Properties ItemValue="EngineValue"/><Items><Synthetic.Value Name="Speed"><Properties><Value Type="f32" Unit="deg/s"><Address Base="0" Offset="0x100"/></Value><DefaultLocale DisplayUnit="rpm" DisplayDPS="0"/><Scheduling UpdateEventId="SYNTHETIC_100Hz"/></Properties></Synthetic.Value><Synthetic.Value Name="State"><Properties><Value Type="enum" EnumID="7"><Address Base="0" Offset="260"/></Value></Properties></Synthetic.Value></Items></Synthetic.Group></Items></Device></TuneConfig>"#
        )
    }
    pub(super) fn a2l() -> String {
        r#"ASAP2_VERSION 1 71
/begin PROJECT SYNTHETIC "Synthetic offline fixture"
/begin MODULE SYNTHETIC "No ECU"
/begin MOD_COMMON "" BYTE_ORDER MSB_FIRST /end MOD_COMMON
/begin COMPU_METHOD SYNTHETIC_UNITS "" IDENTICAL "%9.9" "deg/s" /end COMPU_METHOD
/begin MEASUREMENT SYNTHETIC "" FLOAT32_IEEE SYNTHETIC_UNITS 1 .01 0 100 /end MEASUREMENT
/end MODULE
/end PROJECT
"#
        .into()
    }
    pub(super) fn parse(def: &str, a2l: &str) -> Result<XcpCatalog, CaptureError> {
        XcpCatalog::from_records(
            "SYNTHETIC-PACKAGE-IDENTITY".into(),
            &record(0x2c, def),
            &record(0x2d, a2l),
            &|| false,
        )
    }
    #[test]
    fn reviewed_xcp_catalog_retains_declared_address_meanings_inheritance_events_enums_and_original_records()
     {
        let def = definition();
        let a = a2l();
        let catalog = parse(&def, &a).unwrap();
        assert_eq!(catalog.entries().len(), 2);
        let speed = &catalog.entries()[0].candidates[0];
        assert_eq!(speed.source_path, "Engine.Speed");
        assert_eq!(speed.item_value.as_deref(), Some("EngineValue"));
        assert_eq!(speed.raw_unit, "deg/s");
        assert_eq!(speed.display_unit, "rpm");
        assert_eq!(speed.storage_bytes, Some(4));
        assert_eq!(catalog.events()[0].rate_hz, 100.0);
        assert_eq!(catalog.enums()[&7].values[0].name, "Disabled");
        assert_eq!(catalog.definition().definition_record(), record(0x2c, &def));
        assert_eq!(catalog.a2l().source_bytes(), record(0x2d, &a));
        assert_eq!(catalog.identity().transport_profile, TRANSPORT_PROFILE);
        assert_eq!(catalog.transport()["service_ports"], json!([5555]));
    }
    #[test]
    fn catalog_projection_hash_uses_complete_sorted_native_declarations() {
        let catalog = parse(&definition(), &a2l()).unwrap();
        assert_eq!(
            catalog.projection_sha256(),
            crate::offline_file::hash(&serde_json::to_vec(&catalog.catalog_projection()).unwrap())
        );
    }
    #[test]
    fn empty_device_name_is_an_absent_path_component_as_in_the_legacy_catalog() {
        let catalog = parse(
            &definition().replace("<Device>", "<Device Name=\"\">"),
            &a2l(),
        )
        .unwrap();
        assert_eq!(
            catalog.entries()[0].candidates[0].source_path,
            "Engine.Speed"
        );
    }
    #[test]
    fn another_firmware_is_read_and_marked_when_any_firmware_is_allowed() {
        let def = definition();
        let a = a2l();
        let any = |def: &str, a2l: &str| {
            catalog::read(
                "SYNTHETIC-PACKAGE-IDENTITY".into(),
                &record(0x2c, def),
                &record(0x2d, a2l),
                &|| false,
                true,
            )
        };
        // The reviewed firmware is still known as such.
        let same = any(&def, &a).unwrap();
        assert!(same.identity().reviewed);
        assert_eq!(same.identity().firmware_version, "01.11.0203");
        // Another firmware, build or project is read and says it was not.
        let other = def
            .replace(REVIEWED_FIRMWARE_ID, "SYNTHETIC-OTHER-FIRMWARE")
            .replace("Build=\"0105\"", "Build=\"0099\"");
        let read = any(&other, &a).unwrap();
        assert!(!read.identity().reviewed);
        assert_eq!(read.identity().firmware_id, "SYNTHETIC-OTHER-FIRMWARE");
        assert_eq!(read.identity().system_version["build"], "0099");
        assert_eq!(read.entries().len(), same.entries().len());
        assert!(parse(&other, &a).is_err());
        // The byte order is what the decoding rests on, so it still refuses.
        assert_eq!(
            any(&def, &a.replace("MSB_FIRST", "MSB_LAST"))
                .err()
                .unwrap()
                .code,
            "PCAP_PACKAGE_TRANSPORT_UNSUPPORTED"
        );
    }
    #[test]
    fn xcp_transport_scope_rejects_firmware_target_system_and_a2l_byte_order_substitutions() {
        let def = definition();
        let a = a2l();
        for bad in [
            def.replace(REVIEWED_FIRMWARE_ID, "SYNTHETIC-OTHER-FIRMWARE"),
            def.replace("GPR (M130)", "SYNTHETIC-PROJECT"),
            def.replace("Build=\"0105\"", "Build=\"105\""),
            def.replace("Board=\"4\"", "Board=\"5\""),
        ] {
            assert_eq!(
                parse(&bad, &a).err().unwrap().code,
                "PCAP_PACKAGE_TRANSPORT_UNSUPPORTED"
            );
        }
        assert_eq!(
            parse(&def, &a.replace("MSB_FIRST", "MSB_LAST"))
                .err()
                .unwrap()
                .code,
            "PCAP_PACKAGE_TRANSPORT_UNSUPPORTED"
        );
        assert!(XcpCatalog::from_package_with(b"not a native package", &|| false).is_err());
        assert_eq!(
            XcpCatalog::from_package_with(b"not a native package", &|| true)
                .err()
                .unwrap()
                .code,
            "PCAP_CANCELLED"
        );
    }
    #[test]
    fn ambiguous_and_unsupported_catalog_candidates_remain_declared_without_inferred_scalar_authority()
     {
        let def = definition();
        let duplicate=def.replace("</Items></Synthetic.Group>","<Synthetic.Value Name=\"Other\"><Properties><Value Type=\"f64\" Unit=\"ratio\"><Address Base=\"0\" Offset=\"256\"/></Value></Properties></Synthetic.Value></Items></Synthetic.Group>");
        let catalog = parse(&duplicate, &a2l()).unwrap();
        assert_eq!(catalog.entries()[0].candidates.len(), 2);
        assert_eq!(
            catalog.entries()[0].candidates[0].source_path,
            "Engine.Other"
        );
        assert_eq!(catalog.entries()[0].candidates[0].storage_bytes, None);
        for bad in [
            def.replace("EnumID=\"7\"", "EnumID=\"8\""),
            def.replace("EnumID=\"7\"", ""),
            def.replace(
                "<Properties><Value Type=\"f32\"",
                "<Properties/><Properties><Value Type=\"f32\"",
            ),
            def.replace("Period=\"0.01\"", "Period=\"0\""),
            def.replace("<EnumItem Value=\"1\"", "<EnumItem Value=\"0\""),
        ] {
            assert_eq!(
                parse(&bad, &a2l()).err().unwrap().code,
                "PCAP_PACKAGE_CATALOG_INVALID"
            );
        }
    }
}
