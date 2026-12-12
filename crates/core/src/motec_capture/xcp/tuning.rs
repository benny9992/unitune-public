//! Recorded XCP tuning inputs, explicit canonical conversions and isolated session alignment.
use super::*;
use crate::motec_capture::ordinary::OrdinaryRole;
mod alignment;
mod calculation;
pub mod cell_preview;
mod legacy;
mod result;
pub use alignment::PcapAlignmentEvent;
pub use calculation::calculate_pcap;
pub use legacy::resolve_legacy_pcap_bindings;
pub use result::{PcapCellProposal, PcapDecision, PcapProposal, PcapResult};
pub const PCAP_METHOD: &str = "piggie.pcap-ordinary-lambda-latest-recorded.development.v1";
/// Native in-memory limits; the old adaptive SQLite/spill capacity is not claimed.
pub const MAX_PCAP_CALCULATION_ANCHORS: usize = 100_000;
pub const MAX_PCAP_CALCULATION_CELLS: usize = 4096;
pub const MAX_PCAP_CALCULATION_WORKING_BYTES: usize = 64 * 1024 * 1024;
#[derive(Debug, Clone)]
pub struct PcapTuningChannel {
    id: String,
    legacy_id: String,
    name: String,
    unit: String,
    raw_unit: String,
    stream_key: String,
    sample_count: usize,
    divisor: u32,
}
impl PcapTuningChannel {
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn legacy_id(&self) -> &str {
        &self.legacy_id
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn unit(&self) -> &str {
        &self.unit
    }
    pub fn raw_unit(&self) -> &str {
        &self.raw_unit
    }
    pub fn stream_key(&self) -> &str {
        &self.stream_key
    }
    pub fn sample_count(&self) -> usize {
        self.sample_count
    }
    pub fn divisor(&self) -> u32 {
        self.divisor
    }
}
#[derive(Clone)]
pub struct PcapTuningCapture {
    decoded: Arc<XcpDecodedCapture>,
    channels: Arc<[PcapTuningChannel]>,
}
impl PcapTuningCapture {
    pub fn from_bytes_with(
        bytes: &[u8],
        name: impl Into<String>,
        catalog: &XcpCatalog,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, CaptureError> {
        let included = OrdinaryRole::ALL
            .into_iter()
            .flat_map(crate::motec_capture::ordinary::role_names)
            .map(|name| (*name).to_owned())
            .collect::<std::collections::BTreeSet<_>>();
        let decoded =
            XcpDecodedCapture::from_bytes_with(bytes, name, catalog, Some(&included), cancelled)?;
        if decoded.observations().is_empty() {
            return Err(error(
                "NO_SUPPORTED_PCAP_OBSERVATIONS",
                "No configured M1 XCP tuning-input observations were found.",
            ));
        }
        let channels = decoded
            .channels()
            .iter()
            .map(|channel| {
                let (unit, divisor) = canonical(&channel.source_path, &channel.raw_unit);
                PcapTuningChannel {
                    id: channel.id.clone(),
                    legacy_id: channel.legacy_id.clone(),
                    name: channel.source_path.clone(),
                    unit: unit.into(),
                    raw_unit: channel.raw_unit.clone(),
                    stream_key: channel.stream_key.clone(),
                    sample_count: channel.sample_count,
                    divisor,
                }
            })
            .collect::<Vec<_>>();
        let mut previous = BTreeMap::<&str, &PacketTime>::new();
        for (index, row) in decoded.observations().iter().enumerate() {
            if index.is_multiple_of(1024) {
                check(cancelled)?;
            }
            let channel = channels.get(row.channel_index()).ok_or_else(|| {
                error(
                    "TUNING_PCAP_SOURCE",
                    "A decoded observation has no immutable channel.",
                )
            })?;
            if previous
                .get(channel.stream_key())
                .is_some_and(|time| row.time().compare_coordinate(time) == std::cmp::Ordering::Less)
            {
                return Err(error(
                    "PCAP_TIME_BACKWARDS",
                    "PCAP time goes backwards within one ECU/interface stream; no clock segments are joined for tuning.",
                ));
            }
            previous.insert(channel.stream_key(), row.time());
        }
        check(cancelled)?;
        Ok(Self {
            decoded: Arc::new(decoded),
            channels: channels.into(),
        })
    }
    pub fn decoded(&self) -> &XcpDecodedCapture {
        &self.decoded
    }
    pub fn channels(&self) -> &[PcapTuningChannel] {
        &self.channels
    }
    pub fn source_hash(&self) -> &str {
        self.decoded.source().source_hash()
    }
    pub fn package_hash(&self) -> &str {
        self.decoded.catalog().package_sha256()
    }
    pub fn definition_hash(&self) -> &str {
        self.decoded.catalog().definition().sha256()
    }
    pub fn value(&self, index: usize) -> Result<Option<f64>, CaptureError> {
        let row = self.decoded.observations().get(index).ok_or_else(|| {
            error(
                "TUNING_PCAP_SOURCE",
                "An immutable XCP observation index is missing.",
            )
        })?;
        let channel = self.channels.get(row.channel_index()).ok_or_else(|| {
            error(
                "TUNING_PCAP_SOURCE",
                "An immutable canonical channel index is missing.",
            )
        })?;
        Ok(row
            .native_value()
            .map(|value| value / f64::from(channel.divisor)))
    }
    pub fn visit_alignment(
        &self,
        bindings: &BTreeMap<OrdinaryRole, String>,
        cancelled: &dyn Fn() -> bool,
        visit: impl FnMut(PcapAlignmentEvent) -> Result<(), CaptureError>,
    ) -> Result<usize, CaptureError> {
        alignment::events(self, bindings, cancelled, visit)
    }
}
fn canonical<'a>(name: &str, unit: &'a str) -> (&'a str, u32) {
    match (name, unit) {
        ("Engine.Speed.Reference.Engine Speed", "deg/s") => ("rpm", 6),
        ("Inlet.Manifold.Pressure.Value", "Pa") => ("kPa", 1000),
        _ => (unit, 1),
    }
}
pub fn suggested_pcap_bindings(capture: &PcapTuningCapture) -> BTreeMap<OrdinaryRole, String> {
    OrdinaryRole::ALL
        .into_iter()
        .filter_map(|role| {
            let mut matches = capture.channels.iter().filter(|c| {
                crate::motec_capture::ordinary::role_names(role).contains(&c.name.as_str())
                    && crate::motec_capture::ordinary::role_units(role).contains(&c.unit.as_str())
            });
            let first = matches.next()?;
            matches.next().is_none().then(|| (role, first.id.clone()))
        })
        .collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    pub(super) mod fixture;
    #[test]
    fn typed_pcap_capture_uses_exact_source_package_and_canonical_units_without_rewriting_native_words()
     {
        let catalog = fixture::catalog();
        let bytes = fixture::capture(&[(0, fixture::dto()), (100000, fixture::dto())]);
        let capture =
            PcapTuningCapture::from_bytes_with(&bytes, "SYNTHETIC.pcap", &catalog, &|| false)
                .unwrap();
        assert_eq!(capture.source_hash(), crate::offline_file::hash(&bytes));
        assert_eq!(capture.package_hash(), catalog.package_sha256());
        assert_eq!(capture.definition_hash(), catalog.definition().sha256());
        assert_eq!(capture.channels().len(), 8);
        assert_eq!(suggested_pcap_bindings(&capture).len(), 8);
        assert_eq!(capture.channels()[0].unit(), "rpm");
        assert_eq!(capture.channels()[1].unit(), "kPa");
        assert_eq!(capture.value(0).unwrap(), Some(1000.0));
        assert_eq!(capture.value(1).unwrap(), Some(100.0));
        assert_eq!(
            capture.decoded().observations()[0].native_value(),
            Some(6000.0)
        );
        assert_eq!(
            capture.decoded().observations()[1].native_value(),
            Some(100000.0)
        );
        assert_eq!(capture.channels()[0].sample_count(), 2);
        assert_eq!(capture.decoded().source().source_bytes(), bytes);
    }
    #[test]
    fn recorded_alignment_keeps_every_lambda_last_equal_time_input_and_session_isolation() {
        let catalog = fixture::catalog();
        let mut records = vec![(0, fixture::dto()), (0, fixture::dto())];
        records.extend(fixture::setup_single(2).into_iter().map(|p| (100000, p)));
        records.push((100000, fixture::single(2, 1.1)));
        records.extend(fixture::setup().into_iter().map(|p| (200000, p)));
        records.push((200000, fixture::dto()));
        let bytes = fixture::capture(&records);
        let capture =
            PcapTuningCapture::from_bytes_with(&bytes, "SYNTHETIC.pcap", &catalog, &|| false)
                .unwrap();
        let mut anchors = Vec::new();
        let count = capture
            .visit_alignment(&suggested_pcap_bindings(&capture), &|| false, |event| {
                if let PcapAlignmentEvent::Anchor {
                    ordinal,
                    observation_index,
                    inputs,
                } = event
                {
                    anchors.push((ordinal, observation_index, inputs));
                }
                Ok(())
            })
            .unwrap();
        assert_eq!(count, 4);
        assert_eq!(anchors.len(), 4);
        assert_eq!(anchors[0].2[0], Some(8));
        assert_eq!(anchors[0].2[2], Some(2));
        assert_eq!(anchors[1].2[2], Some(10));
        assert!(anchors[2].2[0].is_none());
        assert_eq!(anchors[2].2[2], Some(16));
        assert!(anchors[3].2.iter().all(Option::is_some));
        let mut bad = suggested_pcap_bindings(&capture);
        bad.insert(
            OrdinaryRole::ManifoldPressure,
            bad[&OrdinaryRole::EngineSpeed].clone(),
        );
        assert!(
            capture
                .visit_alignment(&bad, &|| false, |_| Ok(()))
                .is_err()
        );
        assert!(
            capture
                .visit_alignment(&suggested_pcap_bindings(&capture), &|| true, |_| Ok(()))
                .is_err()
        );
    }
    #[test]
    fn native_pcap_calculation_binds_original_table_and_keeps_complete_decisions() {
        use crate::motec_capture::ordinary::OrdinaryRequest;
        use crate::{CalibrationDocument, CalibrationSession, package_units::PackageUnits};
        let package = include_bytes!("tuning/tests/SYNTHETIC-strict.m1pkg");
        let document = CalibrationDocument::load(
            include_bytes!("tuning/tests/SYNTHETIC-strict.m1cfg"),
            "SYNTHETIC.m1cfg",
        )
        .unwrap();
        let profile = PackageUnits::from_bytes(package, "SYNTHETIC.m1pkg")
            .unwrap()
            .bind(&document)
            .unwrap();
        let catalog = XcpCatalog::from_package_with(package, &|| false).unwrap();
        let session = CalibrationSession::new(document);
        let packet = fixture::values([3000.0, 100000.0, 1.1, 1.0, 1.05, 80.0, 7.0]);
        let bytes = fixture::capture(&[(0, packet.clone()), (100000, packet)]);
        let capture =
            PcapTuningCapture::from_bytes_with(&bytes, "SYNTHETIC.pcap", &catalog, &|| false)
                .unwrap();
        let request = OrdinaryRequest {
            bindings: suggested_pcap_bindings(&capture),
            layer_index: 0,
            minimum_residence_tenths: 1,
        };
        let proposal = calculate_pcap(&session, &profile, &capture, &request, &|| false).unwrap();
        assert_eq!(proposal.result().accepted(), 1);
        assert_eq!(proposal.result().rejected(), 1);
        assert_eq!(proposal.result().reasons()["CELL_DURATION_TOO_SHORT"], 1);
        assert_eq!(proposal.decisions().len(), 2);
        assert_eq!(proposal.result().cells()[0].suggested_percent, "61.2");
        assert!(
            proposal
                .result()
                .is_current(&session, &profile, &capture, &request)
        );
        let view = proposal.result().legacy_result_view(&capture).unwrap();
        assert_eq!(view.as_object().unwrap().len(), 11);
        assert_eq!(view["method"], PCAP_METHOD);
        assert_eq!(view["cells"][0]["first_seconds_exact"], "11/10");
        assert_eq!(view["cells"][0]["span_seconds"], 0.0);
        assert_eq!(
            proposal.result().legacy_result_digest(&capture).unwrap(),
            crate::offline_file::hash(&crate::motec_capture::legacy_canonical_json(&view).unwrap())
        );
        assert!(proposal.evidence_page(0, 201).is_err());
        assert_eq!(proposal.evidence_page(1, 1).unwrap()[0].ordinal(), 1);
        let (other_session, other_profile) = crate::motec_capture::tests::source();
        assert_eq!(
            calculate_pcap(&other_session, &other_profile, &capture, &request, &|| {
                false
            })
            .err()
            .unwrap()
            .code,
            "PCAP_PACKAGE_MISMATCH"
        );
        let mut changed = session.clone();
        let cell = changed.document().items()[0].cells()[0].id().to_owned();
        changed.stage(&cell, "0.8").unwrap();
        assert_eq!(
            calculate_pcap(&changed, &profile, &capture, &request, &|| false)
                .err()
                .unwrap()
                .code,
            "BASELINE_CHANGED"
        );
    }
}
