//! Four immutable source identities; no capture association or tuning approval.
use super::{
    a2l::{A2lCatalog, A2lSummary},
    system::{FixedResourceReview, SystemDefinition, SystemMetadata, SystemProvenance},
};
use crate::{
    CalibrationDocument, CalibrationItemKind,
    log::piglog::{PiglogDocument, PiglogLimits},
    package_units::PackageUnits,
};
use serde::Serialize;
use std::sync::Arc;
mod catalog;
pub use catalog::{ChannelDeclaration, DeclarationIssue};
pub const CONTRACT: &str = "ecuworkbench.m1-source-status-inputs/v1";
#[derive(Debug, Clone, Serialize)]
pub struct SourceHashes {
    pub archive: String,
    pub tune: String,
    pub capture: String,
    pub system: String,
    pub definition: String,
    pub profile: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct NativeTableStatus {
    pub name: String,
    pub unit: Option<String>,
    pub package_unit: Option<String>,
    pub package_value_type: Option<String>,
    pub status: String,
    pub active_shape: Option<[usize; 3]>,
    pub capacity_shape: Option<[usize; 3]>,
    pub axes: Vec<NativeAxisStatus>,
    pub issues: Vec<DeclarationIssue>,
}
#[derive(Debug, Clone, Serialize)]
pub struct NativeAxisStatus {
    pub axis: String,
    pub unit: Option<String>,
    pub active_sites: usize,
    pub stored_sites: usize,
    pub termination: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct CaptureChannelStatus {
    pub id: String,
    pub name: String,
    pub unit: Option<String>,
    pub clock_id: String,
    pub sample_count: usize,
    pub source_path_json_exact: Option<String>,
}
#[derive(Debug, Clone, Serialize)]
pub struct StatusSummary {
    pub contract: String,
    pub session_sha256: String,
    pub sources: SourceHashes,
    pub project_name: String,
    pub firmware_id: String,
    pub tables: Vec<NativeTableStatus>,
    pub capture_channels: Vec<CaptureChannelStatus>,
    pub package_channels: Vec<ChannelDeclaration>,
    pub unresolved_channel_declarations: Vec<DeclarationIssue>,
    pub package_channel_scope: String,
    pub package_tune_binding_scope: String,
    pub unported_catalogs: Vec<String>,
    pub a2l_status: String,
    pub a2l_catalog: Option<A2lSummary>,
    pub clocks: usize,
    pub blocks: usize,
    pub observations_exact: String,
    pub native_tune_tables: usize,
    pub native_tune_parameters: usize,
    pub mapping_state: String,
    pub system_metadata: SystemProvenance,
    pub fixed_resources: FixedResourceReview,
    pub capture_association: String,
    pub operator_confirmed: bool,
    pub calculation_enabled: bool,
    pub export_enabled: bool,
}
pub struct SourceStatusInputs {
    summary: StatusSummary,
    capture: Arc<PiglogDocument>,
    system: Arc<SystemMetadata>,
    a2l: Option<Arc<A2lCatalog>>,
}
impl SourceStatusInputs {
    pub fn from_bytes_with(
        archive: &[u8],
        tune: &[u8],
        capture: &[u8],
        system: &[u8],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, String> {
        check(cancelled)?;
        if !archive.starts_with(b"\xff\xff\0\0Mo\0\x1e\x01\0\0\x14") {
            return Err("STATUS_ARCHIVE_CONTAINER: Choose an original supported Mo package archive; raw packages and invented wrapper fixtures are separate formats.".into());
        }
        let package = PackageUnits::from_bytes(archive, "SourceStatus original archive")
            .map_err(|e| e.to_string())?;
        check(cancelled)?;
        let definition =
            crate::package_units::definition_record(archive).map_err(|e| e.to_string())?;
        let sealed = SystemDefinition::from_record_with(&definition, cancelled)?;
        let system = Arc::new(SystemMetadata::from_definition_with(
            system, &sealed, cancelled,
        )?);
        let a2l = match crate::package_units::a2l_record(archive) {
            Ok(record) => Some(Arc::new(A2lCatalog::from_definition_with(
                &record, &sealed, cancelled,
            )?)),
            Err(e) if e.to_string() == "Package contains no supported A2L record" => None,
            Err(e) => return Err(e.to_string()),
        };
        check(cancelled)?;
        if package.definition_hash() != system.provenance().package_definition_sha256 {
            return Err("STATUS_DEFINITION_BINDING: Native package and system readers refer to different original definitions.".into());
        }
        let native = CalibrationDocument::load(tune, "SourceStatus original M1CFG")
            .map_err(|e| e.to_string())?;
        check(cancelled)?;
        let profile = package.bind(&native).map_err(|e| e.to_string())?;
        check(cancelled)?;
        let capture = Arc::new(
            PiglogDocument::from_bytes_with(
                capture,
                "SourceStatus original Piglog",
                None,
                &PiglogLimits::default(),
                cancelled,
            )
            .map_err(|e| e.to_string())?,
        );
        let (package_channels, unresolved, table_units) = catalog::read(
            system.definition_record(),
            package.definition_hash(),
            cancelled,
        )?;
        if let Some(a2l) = &a2l {
            let ids = package_channels
                .iter()
                .map(|c| c.id.as_str())
                .collect::<std::collections::BTreeSet<_>>();
            if a2l
                .measurements()
                .iter()
                .any(|m| ids.contains(m.name.as_str()))
            {
                return Err("STATUS_PACKAGE_DUPLICATE: A2L and BuiltIn declarations publish the same channel identity; no priority was inferred.".into());
            }
        }
        let resources = system.fixed_resources_with(tune, cancelled)?;
        let tables = ["Engine.Efficiency.Value", "Fuel.Mixture Aim.Main"]
            .into_iter()
            .map(|name| table_status(name, &native, &profile, table_units.get(name)))
            .collect::<Vec<_>>();
        let sources = SourceHashes {
            archive: package.source_hash().into(),
            tune: native.source_hash().into(),
            capture: capture.source_hash().into(),
            system: system.provenance().source_sha256.clone(),
            definition: package.definition_hash().into(),
            profile: profile.identity().into(),
        };
        let identity =
            serde_json::to_vec(&serde_json::json!({"contract":CONTRACT,"sources":sources}))
                .map_err(|e| e.to_string())?;
        let capture_channels = capture
            .channels()
            .iter()
            .map(|c| CaptureChannelStatus {
                id: c.id.clone(),
                name: c.name.clone(),
                unit: c.unit.clone(),
                clock_id: c.clock_id.clone(),
                sample_count: c.sample_count,
                source_path_json_exact: c
                    .source_metadata
                    .get("source_path")
                    .map(|v| v.compact_json()),
            })
            .collect::<Vec<_>>();
        let summary=StatusSummary{contract:CONTRACT.into(),session_sha256:crate::offline_file::hash(&identity),sources,project_name:package.project_name().into(),firmware_id:package.firmware_id().into(),mapping_state:if tables.iter().all(|t|t.status=="bound"){"complete"}else{"incomplete"}.into(),tables,capture_channels,package_channels,unresolved_channel_declarations:unresolved,package_channel_scope:"Direct BuiltIn.Channel declarations plus a separately validated original A2L catalog when present. Duplicate channel identities fail closed; address text is metadata, not ECU read/write authority.".into(),package_tune_binding_scope:"Existing native supported-table definition and active-shape binding only. CFG does not attest firmware identity or prove every calibration byte matches the archive.".into(),unported_catalogs:if a2l.is_some(){vec![]}else{vec!["a2l_measurements:not-present-in-selected-archive".into(),"a2l_calibrations:not-present-in-selected-archive".into()]},a2l_status:if a2l.is_some(){"validated"}else{"not-present"}.into(),a2l_catalog:a2l.as_ref().map(|c|c.summary().clone()),clocks:capture.clocks().len(),blocks:capture.blocks().len(),observations_exact:capture.channels().iter().map(|c|c.sample_count as u128).sum::<u128>().to_string(),native_tune_tables:native.items().iter().filter(|i|i.kind()==CalibrationItemKind::Table).count(),native_tune_parameters:native.items().iter().filter(|i|i.kind()==CalibrationItemKind::Parameter).count(),system_metadata:system.provenance().clone(),fixed_resources:resources,capture_association:"not-established".into(),operator_confirmed:false,calculation_enabled:false,export_enabled:false};
        if serde_json::to_vec(&summary)
            .map_err(|e| e.to_string())?
            .len()
            > 4 * 1024 * 1024
        {
            return Err("STATUS_RESPONSE_BOUND: SourceStatus catalog and evidence exceed4MiB; no partial status was published.".into());
        }
        check(cancelled)?;
        Ok(Self {
            summary,
            capture,
            system,
            a2l,
        })
    }
    pub fn summary(&self) -> &StatusSummary {
        &self.summary
    }
    pub fn capture(&self) -> &PiglogDocument {
        &self.capture
    }
    pub fn system(&self) -> &SystemMetadata {
        &self.system
    }
    pub fn a2l_catalog(&self) -> Option<&A2lCatalog> {
        self.a2l.as_deref()
    }
}
fn check(cancelled: &dyn Fn() -> bool) -> Result<(), String> {
    if cancelled() {
        Err("STATUS_CANCELLED: Four-file SourceStatus loading cancelled before publication.".into())
    } else {
        Ok(())
    }
}
fn table_status(
    name: &str,
    document: &CalibrationDocument,
    profile: &crate::package_units::DisplayProfile,
    package_units: Option<&(Option<String>, Option<String>)>,
) -> NativeTableStatus {
    let mut row = NativeTableStatus {
        name: name.into(),
        unit: None,
        package_unit: package_units.and_then(|v| v.0.clone()),
        package_value_type: package_units.and_then(|v| v.1.clone()),
        status: "unresolved".into(),
        active_shape: None,
        capacity_shape: None,
        axes: vec![],
        issues: vec![],
    };
    let mut matching = document
        .items()
        .iter()
        .filter(|i| i.kind() == CalibrationItemKind::Table && i.name() == name);
    let Some(item) = matching.next() else {
        row.issues.push(catalog::issue(
            "STATUS_TABLE_MISSING",
            name,
            "No exact native table was recorded.",
            None,
            vec![],
        ));
        return row;
    };
    row.unit = item.declared_unit().map(str::to_owned);
    if matching.next().is_some() {
        row.issues.push(catalog::issue(
            "STATUS_TABLE_IDENTITY",
            name,
            "Native table identity is ambiguous.",
            None,
            vec![],
        ));
        return row;
    }
    let Some(shape) = profile.active_shape(document, item.id()) else {
        row.issues.push(catalog::issue(
            "STATUS_TABLE_ACTIVE_SHAPE",
            name,
            "No supported definition-bound active shape was proven.",
            None,
            vec![],
        ));
        return row;
    };
    row.active_shape = Some(std::array::from_fn(|i| {
        shape.axes[i].as_ref().map_or(1, |a| a.sites.len())
    }));
    row.capacity_shape = Some(std::array::from_fn(|i| {
        shape.axes[i].as_ref().map_or(1, |a| a.stored_count)
    }));
    for (index, axis) in ["X", "Y", "Z"].into_iter().enumerate() {
        if let Some(active) = &shape.axes[index] {
            let declaration = item.axes().iter().find(|a| a.name() == axis);
            row.axes.push(NativeAxisStatus {
                axis: axis.into(),
                unit: declaration
                    .and_then(|a| a.declared_unit())
                    .map(str::to_owned),
                active_sites: active.sites.len(),
                stored_sites: active.stored_count,
                termination: format!("{:?}", active.termination),
            });
        }
    }
    row.status = "bound".into();
    row
}
#[cfg(test)]
pub(super) mod fixture;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn four_sources_are_structurally_validated_hash_bound_and_do_not_gain_tuning_authority() {
        let f = fixture::sources();
        let status = SourceStatusInputs::from_bytes_with(
            &f.archive,
            &f.tune,
            &f.capture,
            &f.system,
            &|| false,
        )
        .unwrap();
        let s = status.summary();
        assert_eq!(s.contract, CONTRACT);
        assert_eq!(s.sources.archive, crate::offline_file::hash(&f.archive));
        assert_eq!(s.sources.tune, crate::offline_file::hash(&f.tune));
        assert_eq!(s.sources.capture, crate::offline_file::hash(&f.capture));
        assert_eq!(s.sources.system, crate::offline_file::hash(&f.system));
        assert_eq!(s.tables.len(), 2);
        assert!(s.tables.iter().all(|t| t.status == "bound"));
        assert_eq!(s.tables[0].active_shape, Some([2, 2, 2]));
        assert_eq!(s.tables[0].capacity_shape, Some([2, 3, 2]));
        assert_eq!(s.capture_channels.len(), 4);
        assert_eq!(s.observations_exact, "8");
        assert!(!s.operator_confirmed && !s.calculation_enabled && !s.export_enabled);
        assert_eq!(s.capture_association, "not-established");
        assert_eq!(s.a2l_status, "not-present");
        assert!(
            s.unported_catalogs
                .iter()
                .any(|v| v.starts_with("a2l_measurements"))
        );
    }
    #[test]
    fn source_status_identity_changes_with_original_capture_facts_and_cancels_fail_closed() {
        let f = fixture::sources();
        let first = SourceStatusInputs::from_bytes_with(
            &f.archive,
            &f.tune,
            &f.capture,
            &f.system,
            &|| false,
        )
        .unwrap();
        let capture = fixture::capture_changed(|m| {
            m["future"] = serde_json::json!({"note":"SYNTHETIC changed original evidence"});
        });
        let second =
            SourceStatusInputs::from_bytes_with(&f.archive, &f.tune, &capture, &f.system, &|| {
                false
            })
            .unwrap();
        assert_ne!(
            first.summary().session_sha256,
            second.summary().session_sha256
        );
        assert_eq!(
            first.summary().sources.archive,
            second.summary().sources.archive
        );
        assert_ne!(
            first.summary().sources.capture,
            second.summary().sources.capture
        );
        assert_eq!(first.summary().capture_association, "not-established");
        assert!(
            SourceStatusInputs::from_bytes_with(
                &f.archive,
                &f.tune,
                &f.capture,
                &f.system,
                &|| true
            )
            .is_err()
        );
        let mut corrupt = f.capture;
        corrupt[12] ^= 1;
        assert!(
            SourceStatusInputs::from_bytes_with(&f.archive, &f.tune, &corrupt, &f.system, &|| {
                false
            })
            .is_err()
        );
        assert!(
            SourceStatusInputs::from_bytes_with(
                b"SYNTHETIC invented wrapper",
                &f.tune,
                &capture,
                &f.system,
                &|| false
            )
            .is_err()
        );
    }
    #[test]
    fn unknown_wrapper_names_do_not_become_semantic_channel_identity() {
        let f = fixture::sources();
        let original = fixture::definition();
        let channel = "<BuiltIn.Channel Name=\"Exhaust.Lambda.Normalised\"><Properties><Value Type=\"f32\" Unit=\"LA\"><Address Base=\"0\" Offset=\"0x300\"/></Value></Properties></BuiltIn.Channel>";
        assert!(original.contains(channel));
        let deep = format!(
            "{}{}{}",
            "<UnknownWrapper><Items>".repeat(33),
            channel,
            "</Items></UnknownWrapper>".repeat(33)
        );
        for wrapper in [
            format!(
                "<UnknownWrapper Name=\"SYNTHETIC-ignored-wrapper\"><Items>{channel}</Items></UnknownWrapper>"
            ),
            format!(
                "<UnknownWrapper Name=\"SYNTHETIC-ignored-wrapper\">{channel}</UnknownWrapper>"
            ),
            deep,
        ] {
            let definition = original.replace(channel, &wrapper);
            let status = SourceStatusInputs::from_bytes_with(
                &fixture::archive(&definition),
                &f.tune,
                &f.capture,
                &f.system,
                &|| false,
            )
            .unwrap();
            let channels = &status.summary().package_channels;
            assert!(channels.iter().any(|c| c.id == "Exhaust.Lambda.Normalised"));
            assert!(channels.iter().all(|c| !c.id.contains("SYNTHETIC-ignored")));
        }
        let namespaced = original.replace(channel, &format!("<foreign:BuiltIn.Group xmlns:foreign=\"urn:synthetic\" Name=\"SYNTHETIC-ignored-namespace\"><Items>{channel}</Items></foreign:BuiltIn.Group>"));
        assert!(
            SourceStatusInputs::from_bytes_with(
                &fixture::archive(&namespaced),
                &f.tune,
                &f.capture,
                &f.system,
                &|| false
            )
            .is_err()
        );
        // Declaration payloads retain literal metadata; embedded owners do not
        // participate in the surrounding semantic hierarchy.
        let declaration = format!(
            "<UnknownWrapper><Value>{channel}</Value><Validator>{channel}</Validator></UnknownWrapper>{channel}"
        );
        let definition = original.replace(channel, &declaration);
        let status = SourceStatusInputs::from_bytes_with(
            &fixture::archive(&definition),
            &f.tune,
            &f.capture,
            &f.system,
            &|| false,
        )
        .unwrap();
        assert_eq!(
            status
                .summary()
                .package_channels
                .iter()
                .filter(|c| c.id == "Exhaust.Lambda.Normalised")
                .count(),
            1
        );
    }
    #[test]
    fn catalog_does_not_borrow_duplicate_paths_addresses_or_unknown_units() {
        let f = fixture::sources();
        let def=fixture::definition().replace("<BuiltIn.Channel Name=\"Exhaust.Lambda.Normalised\"><Properties><Value Type=\"f32\" Unit=\"LA\">","<BuiltIn.Channel Name=\"Exhaust.Lambda.Normalised\"><Properties><Value Type=\"f32\">");
        let status = SourceStatusInputs::from_bytes_with(
            &fixture::archive(&def),
            &f.tune,
            &f.capture,
            &f.system,
            &|| false,
        )
        .unwrap();
        let declaration = status
            .summary()
            .package_channels
            .iter()
            .find(|c| c.id == "Exhaust.Lambda.Normalised")
            .unwrap();
        assert_eq!(declaration.unit, None);
        assert!(declaration.definition_byte_offset > 12);
        assert_eq!(declaration.address_attributes["Base"], "0");
        let extra = "<BuiltIn.Channel Name=\"Engine.Speed.Reference.Engine Speed\"><Properties><Value Type=\"f32\" Unit=\"deg/s\"><Address Base=\"0\" Offset=\"0x400\"/></Value></Properties></BuiltIn.Channel>";
        let mut def = fixture::definition();
        let at = def.rfind("</Items></Device>").unwrap();
        def.insert_str(at, extra);
        let status = SourceStatusInputs::from_bytes_with(
            &fixture::archive(&def),
            &f.tune,
            &f.capture,
            &f.system,
            &|| false,
        )
        .err()
        .unwrap();
        assert!(status.contains("Ambiguous package channel identity"));
        let record = fixture::record(0x201, 0x2c, def.as_bytes());
        let (_, issues, _) =
            catalog::read(&record, &crate::offline_file::hash(&record), &|| false).unwrap();
        assert_eq!(
            issues
                .iter()
                .filter(|i| i.id == "Engine.Speed.Reference.Engine Speed"
                    && i.code == "M1_CHANNEL_PATH_AMBIGUOUS")
                .count(),
            2
        );
    }
    #[test]
    fn complete_source_status_catalog_is_guarded_before_publication() {
        let f = fixture::sources();
        let def = fixture::definition().replace(
            "<BuiltIn.Channel Name=\"Exhaust.Lambda.Normalised\">",
            &format!(
                "<BuiltIn.Channel Name=\"Exhaust.Lambda.Normalised\" SyntheticEvidence=\"{}\">",
                "x".repeat(4 * 1024 * 1024)
            ),
        );
        let error = SourceStatusInputs::from_bytes_with(
            &fixture::archive(&def),
            &f.tune,
            &f.capture,
            &f.system,
            &|| false,
        )
        .err()
        .unwrap();
        assert!(error.starts_with("STATUS_RESPONSE_BOUND"), "{error}");
    }
    #[test]
    fn complete_a2l_is_private_summary_is_compact_and_exact_measurement_handoff_is_available() {
        use crate::source_status::quick_lambda::QuickLambdaRole;
        let f = fixture::sources();
        let archive = fixture::archive_with_records(&fixture::definition(), &[fixture::a2l()]);
        let capture = fixture::capture_changed(|m| {
            m["channels"][1]["source_path"] = serde_json::json!("Inlet.Manifold.Pressure")
        });
        let status =
            SourceStatusInputs::from_bytes_with(&archive, &f.tune, &capture, &f.system, &|| false)
                .unwrap();
        assert_eq!(status.summary().a2l_status, "validated");
        assert!(status.summary().unported_catalogs.is_empty());
        assert_eq!(
            status.summary().a2l_catalog.as_ref().unwrap().measurements,
            1
        );
        assert!(
            status
                .a2l_catalog()
                .unwrap()
                .measurement("Inlet.Manifold.Pressure")
                .unwrap()
                .description
                .contains("private A2L")
        );
        assert!(
            !serde_json::to_string(status.summary())
                .unwrap()
                .contains("private A2L")
        );
        let review = status
            .quick_lambda_inputs_with(&Default::default(), &|| false)
            .unwrap();
        assert_eq!(review.bound, 5);
        let pressure = review
            .bindings
            .iter()
            .find(|r| r.role == QuickLambdaRole::ManifoldPressure)
            .unwrap();
        assert!(pressure.package_declaration.is_none());
        assert!(pressure.package_a2l_measurement.is_some());
        assert_eq!(pressure.package_unit.as_deref(), Some("Pa"));
        assert_eq!(
            pressure
                .package_a2l_measurement
                .as_ref()
                .unwrap()
                .source
                .record_sha256,
            status.summary().a2l_catalog.as_ref().unwrap().record_sha256
        );
        let duplicate = fixture::record(
            0x201,
            0x2d,
            std::str::from_utf8(&fixture::a2l()[12..])
                .unwrap()
                .replace("Inlet.Manifold.Pressure", "Inlet.Manifold.Pressure.Value")
                .as_bytes(),
        );
        let archive = fixture::archive_with_records(&fixture::definition(), &[duplicate]);
        assert!(
            SourceStatusInputs::from_bytes_with(&archive, &f.tune, &f.capture, &f.system, &|| {
                false
            })
            .err()
            .unwrap()
            .starts_with("STATUS_PACKAGE_DUPLICATE")
        );
        let ambiguous = fixture::archive_with_records(
            &fixture::definition(),
            &[fixture::a2l(), fixture::a2l()],
        );
        assert!(
            SourceStatusInputs::from_bytes_with(
                &ambiguous,
                &f.tune,
                &f.capture,
                &f.system,
                &|| false
            )
            .err()
            .unwrap()
            .contains("ambiguous A2L")
        );
        let malformed = fixture::archive_with_records(
            &fixture::definition(),
            &[fixture::record(0x201, 0x2d, b"/begin PROJECT SYNTHETIC")],
        );
        assert!(
            SourceStatusInputs::from_bytes_with(
                &malformed,
                &f.tune,
                &f.capture,
                &f.system,
                &|| false
            )
            .err()
            .unwrap()
            .starts_with("A2L_BLOCK_UNCLOSED")
        );
    }
}
