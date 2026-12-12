//! Source-bound retained XCP timing evidence; never acquisition or sample pairing.
use crate::log::piglog::{
    PiglogClock, PiglogDocument, PiglogEndian, PiglogGridKind, PiglogJson, PiglogObservationRef,
    PiglogRate, PiglogType,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
#[derive(Debug, Clone, Serialize)]
pub struct TimingProof {
    pub contract: String,
    pub status: String,
    pub piglog_sha256: String,
    pub capture_sha256: Option<String>,
    pub common_origin_ns: Option<String>,
    pub tick_hz: Option<String>,
    pub checked_observations: usize,
    pub relative_origin_mismatches: usize,
    pub first_origin_mismatch_index: Option<usize>,
    pub first_capture_timestamp_ns: Option<String>,
    pub last_capture_timestamp_ns: Option<String>,
    pub unsupported_evidence: Option<String>,
    pub absolute_timestamp_storage: Option<TimingColumn>,
    pub packet_timing: PacketTimingProof,
    pub scope: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct PacketTimingProof {
    pub status: String,
    pub sequence_contract: String,
    pub checked_observations: usize,
    pub route_mismatches: usize,
    pub first_route_mismatch_index: Option<usize>,
    pub unsupported_evidence: Option<String>,
    pub sequence_sha256: Option<String>,
    pub columns: Vec<TimingColumn>,
    pub scope: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct TimingColumn {
    pub name: String,
    pub value_type: String,
    pub endian: String,
    pub block_id: String,
    pub byte_offset: usize,
    pub byte_length: usize,
}
const FIELDS: [(&str, PiglogType); 11] = [
    ("capture_timestamp", PiglogType::U64),
    ("ecu_timestamp_raw", PiglogType::U32),
    ("xcp_counter", PiglogType::U16),
    ("cycle_counter", PiglogType::U8),
    ("packet_index", PiglogType::U32),
    ("source_record_offset", PiglogType::U64),
    ("session_index", PiglogType::U32),
    ("client_port", PiglogType::U16),
    ("service_port", PiglogType::U16),
    ("daq", PiglogType::U16),
    ("odt", PiglogType::U8),
];
#[derive(Clone)]
struct Column<'a> {
    bytes: &'a [u8],
    kind: PiglogType,
    endian: PiglogEndian,
    metadata: TimingColumn,
}
impl Column<'_> {
    fn value(&self, index: usize) -> Result<u64, String> {
        let width = self.kind.width();
        let at = index
            .checked_mul(width)
            .ok_or("TIMING_STORAGE: Word offset overflow")?;
        let bytes = self
            .bytes
            .get(at..at + width)
            .ok_or("TIMING_STORAGE: Missing validated timing word")?;
        let mut word = [0_u8; 8];
        match self.endian {
            PiglogEndian::Little => {
                word[..width].copy_from_slice(bytes);
                Ok(u64::from_le_bytes(word))
            }
            PiglogEndian::Big => {
                word[8 - width..].copy_from_slice(bytes);
                Ok(u64::from_be_bytes(word))
            }
        }
    }
}
struct Origin<'a> {
    capture_sha256: String,
    nanoseconds: u64,
    absolute: Column<'a>,
}
struct Route {
    index: usize,
    rate: PiglogRate,
    declaration_digest: [u8; 32],
    session_id: String,
}
struct Packet<'a> {
    columns: Vec<Column<'a>>,
    routes: BTreeMap<[u64; 5], Route>,
    segments: Vec<bool>,
}
pub(crate) struct TimingTracker<'a> {
    capture: &'a PiglogDocument,
    channel: usize,
    clock: usize,
    origin: Option<Origin<'a>>,
    packet: Option<Packet<'a>>,
    origin_issue: Option<String>,
    packet_issue: Option<String>,
    checked: usize,
    packet_checked: usize,
    origin_mismatches: usize,
    packet_mismatches: usize,
    first_origin_mismatch: Option<usize>,
    first_packet_mismatch: Option<usize>,
    first_capture: Option<u64>,
    last_capture: Option<u64>,
    digest: Sha256,
}
impl<'a> TimingTracker<'a> {
    pub(crate) fn new(
        capture: &'a PiglogDocument,
        channel: usize,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, String> {
        check(cancelled)?;
        let channel_meta = capture
            .channels()
            .get(channel)
            .ok_or("TIMING_CHANNEL: Unknown immutable channel")?;
        let clock = capture
            .clocks()
            .iter()
            .position(|c| c.id == channel_meta.clock_id)
            .ok_or("TIMING_CLOCK: Missing validated clock")?;
        let (origin, origin_issue) = match origin(capture, &capture.clocks()[clock]) {
            Ok(value) => (Some(value), None),
            Err(error) => (None, Some(error)),
        };
        let (packet, packet_issue) = if origin.is_some() {
            match packet(capture, &capture.clocks()[clock], cancelled) {
                Ok(value) => (Some(value), None),
                Err(error) if error.starts_with("TIMING_CANCELLED") => return Err(error),
                Err(error) => (None, Some(error)),
            }
        } else {
            (None, None)
        };
        let mut digest = Sha256::new();
        digest.update(b"ecuworkbench.m1-retained-packet-sequence/v1\0");
        Ok(Self {
            capture,
            channel,
            clock,
            origin,
            packet,
            origin_issue,
            packet_issue,
            checked: 0,
            packet_checked: 0,
            origin_mismatches: 0,
            packet_mismatches: 0,
            first_origin_mismatch: None,
            first_packet_mismatch: None,
            first_capture: None,
            last_capture: None,
            digest,
        })
    }
    pub(crate) fn can_verify_origin(&self) -> bool {
        self.origin.is_some()
    }
    pub(crate) fn observe(&mut self, observation: &PiglogObservationRef<'_>) -> Result<(), String> {
        let meta = &self.capture.channels()[self.channel];
        if observation.channel_id != meta.id
            || observation.clock_id != meta.clock_id
            || observation.index >= meta.sample_count
        {
            return Err("TIMING_REFERENCE: Observation is outside this immutable channel.".into());
        }
        let Some(origin) = &self.origin else {
            return Ok(());
        };
        if observation.index != self.checked
            || self.capture.tick_at(self.clock, observation.index) != Some(observation.tick)
        {
            return Err("TIMING_REFERENCE: Complete timing proof requires the exact original prefix in source order.".into());
        }
        let absolute = origin.absolute.value(observation.index)?;
        self.checked += 1;
        if self.first_capture.is_none() {
            self.first_capture = Some(absolute);
        }
        self.last_capture = Some(absolute);
        if absolute.checked_sub(origin.nanoseconds) != Some(observation.tick) {
            self.origin_mismatches += 1;
            self.first_origin_mismatch.get_or_insert(observation.index);
        }
        let Some(packet) = &self.packet else {
            return Ok(());
        };
        let mut values = [0_u64; 11];
        for (value, column) in values.iter_mut().zip(&packet.columns) {
            *value = column.value(observation.index)?;
        }
        self.packet_checked += 1;
        let key = [values[6], values[7], values[8], values[9], values[10]];
        let route = packet.routes.get(&key);
        let segment = &self.capture.clocks()[self.clock].segments[observation.segment_index];
        let valid = route.is_some_and(|r| {
            packet.segments.get(observation.segment_index) == Some(&true)
                && integer(segment.evidence.get("route_index"), u64::MAX).ok()
                    == Some(r.index as u64)
        });
        if !valid {
            self.packet_mismatches += 1;
            self.first_packet_mismatch.get_or_insert(observation.index);
            return Ok(());
        }
        self.digest.update(observation.tick.to_le_bytes());
        for value in values {
            self.digest.update(value.to_le_bytes());
        }
        self.digest.update((segment.start as u64).to_le_bytes());
        self.digest.update((segment.stop as u64).to_le_bytes());
        self.digest.update(route.unwrap().declaration_digest);
        Ok(())
    }
    pub(crate) fn result(&self) -> TimingProof {
        let count = self.capture.channels()[self.channel].sample_count;
        let verified =
            self.origin.is_some() && self.checked == count && self.origin_mismatches == 0;
        let packet_verified = verified
            && self.packet.is_some()
            && self.packet_checked == count
            && self.packet_mismatches == 0;
        TimingProof{contract:"ecuworkbench.m1-retained-xcp-timing/v1".into(),status:if verified{"verified"}else{"not-established"}.into(),piglog_sha256:self.capture.source_hash().into(),capture_sha256:self.origin.as_ref().map(|o|o.capture_sha256.clone()),common_origin_ns:self.origin.as_ref().map(|o|o.nanoseconds.to_string()),tick_hz:self.origin.as_ref().map(|_|"1000000000".into()),checked_observations:self.checked,relative_origin_mismatches:self.origin_mismatches,first_origin_mismatch_index:self.first_origin_mismatch,first_capture_timestamp_ns:self.first_capture.map(|v|v.to_string()),last_capture_timestamp_ns:self.last_capture.map(|v|v.to_string()),unsupported_evidence:self.origin_issue.clone(),absolute_timestamp_storage:self.origin.as_ref().map(|o|o.absolute.metadata.clone()),packet_timing:PacketTimingProof{status:if packet_verified{"verified"}else{"not-established"}.into(),sequence_contract:"ecuworkbench.m1-retained-packet-sequence/v1".into(),checked_observations:self.packet_checked,route_mismatches:self.packet_mismatches,first_route_mismatch_index:self.first_packet_mismatch,unsupported_evidence:self.packet_issue.clone(),sequence_sha256:packet_verified.then(||format!("{:x}",self.digest.clone().finalize())),columns:self.packet.as_ref().map_or_else(Vec::new,|p|p.columns.iter().map(|c|c.metadata.clone()).collect()),scope:"Complete selected fixed-word timing sequence and source-bound route declaration digests, including segment boundaries; no physical simultaneity or pairing authority.".into()},scope:"Internal consistency of retained Piglog evidence only; original packet capture is not reopened. Recorded capture arrival does not establish ECU acquisition time.".into()}
    }
}
pub(crate) fn prove(
    capture: &PiglogDocument,
    channel: usize,
    cancelled: &dyn Fn() -> bool,
) -> Result<TimingProof, String> {
    let mut tracker = TimingTracker::new(capture, channel, cancelled)?;
    if tracker.can_verify_origin() {
        for index in 0..capture.channels()[channel].sample_count {
            check(cancelled)?;
            let observation = capture
                .observation_ref(channel, index)
                .ok_or("TIMING_REFERENCE: Missing immutable observation")?;
            tracker.observe(&observation)?;
        }
    }
    check(cancelled)?;
    Ok(tracker.result())
}
fn need(ok: bool, message: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(message.into()) }
}
fn check(cancelled: &dyn Fn() -> bool) -> Result<(), String> {
    need(
        !cancelled(),
        "TIMING_CANCELLED: Retained timing verification cancelled before publication.",
    )
}
fn integer(value: Option<&PiglogJson>, maximum: u64) -> Result<u64, String> {
    value
        .and_then(PiglogJson::number_literal)
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|v| *v <= maximum)
        .ok_or_else(|| "Unsupported unsigned timing declaration".into())
}
fn column<'a>(
    capture: &'a PiglogDocument,
    clock: &PiglogClock,
    name: &str,
    kind: PiglogType,
) -> Result<Column<'a>, String> {
    let storage = clock
        .timing
        .get(name)
        .ok_or_else(|| format!("Missing fixed timing column {name}"))?;
    need(
        storage.kind == kind,
        &format!("Unsupported storage declaration for {name}"),
    )?;
    let (index, block) = capture
        .blocks()
        .iter()
        .enumerate()
        .find(|(_, b)| b.id == storage.block_id)
        .ok_or("Missing timing block")?;
    let bytes = capture
        .block_bytes(index)
        .ok_or("Missing immutable timing bytes")?;
    need(
        bytes.len() == clock.sample_count * kind.width(),
        "Wrong complete timing column length",
    )?;
    Ok(Column {
        bytes,
        kind,
        endian: storage.endian,
        metadata: TimingColumn {
            name: name.into(),
            value_type: match kind {
                PiglogType::U8 => "u8",
                PiglogType::U16 => "u16",
                PiglogType::U32 => "u32",
                PiglogType::U64 => "u64",
                _ => return Err("Unsupported timing scalar".into()),
            }
            .into(),
            endian: match storage.endian {
                PiglogEndian::Little => "le",
                PiglogEndian::Big => "be",
            }
            .into(),
            block_id: block.id.clone(),
            byte_offset: block.byte_offset,
            byte_length: block.byte_length,
        },
    })
}
fn origin<'a>(capture: &'a PiglogDocument, clock: &PiglogClock) -> Result<Origin<'a>, String> {
    let source = capture
        .source_metadata()
        .get("source")
        .ok_or("No retained capture provenance object")?;
    need(
        source.get("format").and_then(PiglogJson::as_str) == Some("motec.m1.xcp-on-ethernet-pcap"),
        "No supported M1 XCP capture provenance",
    )?;
    let provenance = source
        .get("capture")
        .ok_or("Original capture identity is missing")?;
    let hash = provenance
        .get("sha256")
        .and_then(PiglogJson::as_str)
        .ok_or("Original capture SHA256 is missing")?;
    need(
        hash.len() == 64
            && hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "Original capture SHA256 is malformed",
    )?;
    need(
        matches!(
            provenance.get("format").and_then(PiglogJson::as_str),
            Some("PCAP" | "PCAPNG")
        ),
        "Unsupported original capture format",
    )?;
    let native = &clock.source_metadata;
    need(
        clock.kind == PiglogGridKind::SparseU64
            && clock.tick_hz == 1_000_000_000
            && native.get("kind").and_then(PiglogJson::as_str) == Some("sparse_integer_grid_u64")
            && native.get("id").and_then(PiglogJson::as_str) == Some(clock.id.as_str())
            && integer(native.get("rate_hz"), u64::MAX)? == 1_000_000_000,
        "No supported nanosecond XCP clock declaration",
    )?;
    let indices = clock
        .indices
        .as_ref()
        .ok_or("Missing relative tick storage")?;
    need(
        indices.kind == PiglogType::U64
            && indices.endian == PiglogEndian::Little
            && native.get("index_block").and_then(PiglogJson::as_str)
                == Some(indices.block_id.as_str())
            && native.get("index_endian").and_then(PiglogJson::as_str) == Some("le"),
        "Native relative ticks do not match the retained clock",
    )?;
    need(
        clock.origin.as_deref() == Some("first-selected-xcp-capture-sample")
            && native.get("time_origin").and_then(PiglogJson::as_str) == clock.origin.as_deref(),
        "No supported common-origin declaration",
    )?;
    let timing = native
        .get("source_timing")
        .ok_or("Source timing is not recorded")?;
    need(
        timing.get("transport").and_then(PiglogJson::as_str) == Some("xcp-on-ethernet-udp"),
        "Unsupported timing transport",
    )?;
    let origin = timing
        .get("common_origin_capture_timestamp_nanoseconds")
        .and_then(PiglogJson::as_str)
        .filter(|s| (1..=20).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse::<u64>().ok())
        .ok_or("Missing exact u64 capture origin")?;
    need(
        timing
            .get("capture_timestamp")
            .and_then(|v| v.get("unit"))
            .and_then(PiglogJson::as_str)
            == Some("ns-since-unix-epoch"),
        "Unsupported capture timestamp unit",
    )?;
    Ok(Origin {
        capture_sha256: hash.into(),
        nanoseconds: origin,
        absolute: column(capture, clock, "capture_timestamp", PiglogType::U64)?,
    })
}
fn packet<'a>(
    capture: &'a PiglogDocument,
    clock: &PiglogClock,
    cancelled: &dyn Fn() -> bool,
) -> Result<Packet<'a>, String> {
    let columns = FIELDS
        .iter()
        .map(|(name, kind)| column(capture, clock, name, *kind))
        .collect::<Result<Vec<_>, _>>()?;
    let raw = clock
        .source_metadata
        .get("source_timing")
        .and_then(|v| v.get("session_routes"))
        .and_then(PiglogJson::as_array)
        .filter(|r| !r.is_empty() && r.len() <= 8192)
        .ok_or("Packet route declarations are missing or unsupported")?;
    let mut routes = BTreeMap::new();
    for (index, value) in raw.iter().enumerate() {
        check(cancelled)?;
        let names = [
            ("session_index", u32::MAX as u64),
            ("client_port", u16::MAX as u64),
            ("service_port", u16::MAX as u64),
            ("daq", u16::MAX as u64),
            ("odt", u8::MAX as u64),
        ];
        let mut key = [0; 5];
        for (out, (name, max)) in key.iter_mut().zip(names) {
            *out = integer(value.get(name), max)?;
        }
        let rate = value
            .get("rate_hz")
            .and_then(PiglogJson::number_literal)
            .ok_or("Unsupported native route rate")?;
        need(
            rate.parse::<f64>().is_ok_and(|n| n.is_finite() && n > 0.0),
            "Unsupported native route rate",
        )?;
        let event = integer(value.get("event"), u32::MAX as u64)?;
        let prescaler = integer(value.get("prescaler"), u32::MAX as u64)?;
        need(prescaler > 0, "Missing positive route prescaler")?;
        let name = value
            .get("event_name")
            .and_then(PiglogJson::as_str)
            .ok_or("Missing route event name")?;
        let declaration=serde_json::to_vec(&serde_json::json!({"event":event,"event_name":name,"prescaler":prescaler,"native_rate_hz_literal":rate})).map_err(|e|e.to_string())?;
        let digest: [u8; 32] = Sha256::digest(declaration).into();
        need(
            routes
                .insert(
                    key,
                    Route {
                        index,
                        rate: PiglogRate {
                            literal: rate.into(),
                        },
                        declaration_digest: digest,
                        session_id: format!("xcp:{}:{}:{}", key[1], key[2], key[0]),
                    },
                )
                .is_none(),
            "Duplicate packet route identity",
        )?;
    }
    let mut indexed = vec![None; routes.len()];
    for route in routes.values() {
        indexed[route.index] = Some(route);
    }
    let mut segments = Vec::new();
    for segment in &clock.segments {
        check(cancelled)?;
        let route = integer(segment.evidence.get("route_index"), u64::MAX)
            .ok()
            .and_then(|i| usize::try_from(i).ok())
            .and_then(|i| indexed.get(i))
            .and_then(|v| *v);
        segments.push(route.is_some_and(|r| {
            segment.evidence.get("kind").and_then(PiglogJson::as_str) == Some("declared-xcp-route")
                && rate_equal(segment.native_rate.as_ref(), Some(&r.rate))
                && segment.session_id.as_deref() == Some(r.session_id.as_str())
        }));
    }
    Ok(Packet {
        columns,
        routes,
        segments,
    })
}
pub(crate) fn rate_equal(a: Option<&PiglogRate>, b: Option<&PiglogRate>) -> bool {
    let (Some(a), Some(b)) = (a, b) else {
        return a.is_none() && b.is_none();
    };
    let integer = |value: &PiglogRate| {
        value
            .literal
            .bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| value.literal.parse::<u128>().ok())
            .flatten()
    };
    match (integer(a), integer(b)) {
        (Some(a), Some(b)) => a == b,
        (Some(a), None) => b
            .literal
            .parse::<f64>()
            .is_ok_and(|b| b.fract() == 0.0 && b as u128 == a),
        (None, Some(b)) => a
            .literal
            .parse::<f64>()
            .is_ok_and(|a| a.fract() == 0.0 && a as u128 == b),
        (None, None) => a.literal.parse::<f64>().ok() == b.literal.parse::<f64>().ok(),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retained_xcp_origin_and_packet_evidence_preserve_exact_large_words_without_pairing() {
        let bytes = crate::source_status::inputs::fixture::xcp_capture();
        let doc = PiglogDocument::from_bytes(&bytes, "SYNTHETIC XCP capture").unwrap();
        let proof = prove(&doc, 0, &|| false).unwrap();
        assert_eq!(proof.status, "verified");
        assert_eq!(proof.common_origin_ns.as_deref(), Some("9007199254740993"));
        assert_eq!(
            proof.first_capture_timestamp_ns.as_deref(),
            Some("9007199254740993")
        );
        assert_eq!(
            proof.last_capture_timestamp_ns.as_deref(),
            Some("9007199254741013")
        );
        assert_eq!(proof.checked_observations, 2);
        assert_eq!(proof.packet_timing.status, "verified");
        assert_eq!(proof.packet_timing.checked_observations, 2);
        assert_eq!(
            proof.packet_timing.sequence_sha256.as_ref().unwrap().len(),
            64
        );
        assert!(proof.scope.contains("not reopened"));
    }
    #[test]
    fn unsupported_origin_and_incomplete_packet_evidence_never_become_verified() {
        let bytes = crate::source_status::inputs::fixture::capture();
        let doc = PiglogDocument::from_bytes(&bytes, "SYNTHETIC no XCP provenance").unwrap();
        let proof = prove(&doc, 0, &|| false).unwrap();
        assert_eq!(proof.status, "not-established");
        assert_eq!(proof.checked_observations, 0);
        assert!(proof.common_origin_ns.is_none());
        assert!(proof.packet_timing.sequence_sha256.is_none());
        let raw = crate::source_status::inputs::fixture::xcp_capture();
        let bytes =
            crate::source_status::inputs::fixture::capture_bytes_changed_blocks(&raw, |m, _| {
                m["clocks"][0]["source_timing"]["session_routes"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("event");
            });
        let doc = PiglogDocument::from_bytes(&bytes, "SYNTHETIC missing event").unwrap();
        let proof = prove(&doc, 0, &|| false).unwrap();
        assert_eq!(proof.status, "verified");
        assert_eq!(proof.packet_timing.status, "not-established");
        assert!(proof.packet_timing.unsupported_evidence.is_some());
        assert_eq!(proof.packet_timing.checked_observations, 0);
        let bytes = crate::source_status::inputs::fixture::capture_bytes_changed_blocks(
            &raw,
            |m, blocks| {
                m["clocks"][0]["source_timing"]["ecu_timestamp_raw"]["type"] =
                    serde_json::json!("u64");
                blocks
                    .iter_mut()
                    .find(|b| b.0 == "ecu_timestamp_raw")
                    .unwrap()
                    .1 = [500_u64, 501]
                    .into_iter()
                    .flat_map(u64::to_le_bytes)
                    .collect();
            },
        );
        let doc = PiglogDocument::from_bytes(&bytes, "SYNTHETIC unsupported fixed word").unwrap();
        let proof = prove(&doc, 0, &|| false).unwrap();
        assert_eq!(proof.status, "verified");
        assert_eq!(proof.packet_timing.status, "not-established");
        assert!(proof.packet_timing.sequence_sha256.is_none());
    }
    #[test]
    fn complete_prefix_and_exact_rate_comparison_are_required_for_timing_proof() {
        let bytes = crate::source_status::inputs::fixture::xcp_capture();
        let doc = PiglogDocument::from_bytes(&bytes, "SYNTHETIC prefix").unwrap();
        let mut tracker = TimingTracker::new(&doc, 0, &|| false).unwrap();
        assert!(
            tracker
                .observe(&doc.observation_ref(0, 1).unwrap())
                .is_err()
        );
        tracker
            .observe(&doc.observation_ref(0, 0).unwrap())
            .unwrap();
        assert!(
            tracker
                .observe(&doc.observation_ref(0, 0).unwrap())
                .is_err()
        );
        assert_eq!(tracker.result().status, "not-established");
        assert!(prove(&doc, 0, &|| true).is_err());
        assert!(rate_equal(
            Some(&PiglogRate {
                literal: "100".into()
            }),
            Some(&PiglogRate {
                literal: "100.0".into()
            })
        ));
        assert!(!rate_equal(
            Some(&PiglogRate {
                literal: u64::MAX.to_string()
            }),
            Some(&PiglogRate {
                literal: "18446744073709551616.0".into()
            })
        ));
    }
}
