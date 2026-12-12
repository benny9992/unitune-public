//! Serial recorded DAQ state and immutable native-word observations; no network operations.
use super::*;

use crate::log::pcap::{IncompleteTailPolicy, PcapDocument};
use std::collections::BTreeSet;
mod reader;
pub const MAX_XCP_OBSERVATIONS: usize = 1_000_000;
pub const MAX_XCP_CHANNELS: usize = 16_384;
pub const MAX_XCP_SESSIONS: usize = 65_536;
/// The recorded IEEE word can be invalid/nonfinite. A finite word has unknown
/// sensor validity; this is separate from native LD validity-marker bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XcpValidity {
    Unknown,
    Invalid,
}
#[derive(Debug, Clone, Serialize)]
pub struct XcpDaqMode {
    pub mode: u8,
    pub event: u16,
    pub prescaler: u8,
    pub priority: u8,
    pub configured_by_packet_index: usize,
}
#[derive(Debug, Clone, Serialize)]
pub struct XcpSession {
    pub ecu_key: String,
    pub flow_key: String,
    pub session_key: String,
    pub session_index: u64,
    pub session_reason: &'static str,
    pub client_ip: String,
    pub ecu_ip: String,
    pub client_port: u16,
    pub service_port: u16,
    pub client_mac: String,
    pub ecu_mac: String,
    pub section_index: usize,
    pub interface_id: usize,
    pub vlan_ids: Vec<u16>,
}
#[derive(Debug, Clone, Serialize)]
pub struct XcpChannel {
    pub id: String,
    pub source_channel_key: String,
    pub source_path: String,
    pub stream_key: String,
    pub legacy_id: String,
    pub native_type: String,
    pub raw_unit: String,
    pub display_unit: String,
    pub enum_id: Option<u32>,
    pub base: u8,
    pub address: u32,
    pub sample_count: usize,
}
#[derive(Debug, Clone)]
pub struct XcpObservation {
    channel_index: usize,
    session_index: usize,
    time: Arc<PacketTime>,
    packet_index: usize,
    source_record_offset: usize,
    raw_u32: u32,
    value: Option<f64>,
    source_validity: XcpValidity,
    numeric_state: &'static str,
    xcp_counter: u16,
    cycle_counter: u8,
    daq: u16,
    odt: u8,
    ecu_timestamp_raw: u32,
    entry_index: usize,
    configured_by_packet_index: usize,
    daq_mode: Option<XcpDaqMode>,
}
impl XcpObservation {
    pub fn channel_index(&self) -> usize {
        self.channel_index
    }
    pub fn session_index(&self) -> usize {
        self.session_index
    }
    pub fn time(&self) -> &PacketTime {
        &self.time
    }
    pub fn packet_index(&self) -> usize {
        self.packet_index
    }
    pub fn source_record_offset(&self) -> usize {
        self.source_record_offset
    }
    pub fn raw_u32(&self) -> u32 {
        self.raw_u32
    }
    pub fn native_value(&self) -> Option<f64> {
        self.value
    }
    pub fn source_validity(&self) -> XcpValidity {
        self.source_validity
    }
    pub fn numeric_state(&self) -> &'static str {
        self.numeric_state
    }
    pub fn xcp_counter(&self) -> u16 {
        self.xcp_counter
    }
    pub fn cycle_counter(&self) -> u8 {
        self.cycle_counter
    }
    pub fn daq(&self) -> u16 {
        self.daq
    }
    pub fn odt(&self) -> u8 {
        self.odt
    }
    pub fn ecu_timestamp_raw(&self) -> u32 {
        self.ecu_timestamp_raw
    }
    pub fn entry_index(&self) -> usize {
        self.entry_index
    }
    pub fn configured_by_packet_index(&self) -> usize {
        self.configured_by_packet_index
    }
    pub fn daq_mode(&self) -> Option<&XcpDaqMode> {
        self.daq_mode.as_ref()
    }
}
#[derive(Debug, Clone, Default, Serialize)]
pub struct XcpDecodeSummary {
    pub complete_scan: bool,
    pub xcp_frame_count: usize,
    pub dto_count: usize,
    pub semantic_sample_count: usize,
    pub session_count: usize,
    pub diagnostic_counts: BTreeMap<String, usize>,
    pub compiled_daq_plan_count: usize,
}
#[derive(Clone)]
pub struct XcpDecodedCapture {
    source: Arc<PcapDocument>,
    catalog: Arc<XcpCatalog>,
    channels: Arc<[XcpChannel]>,
    sessions: Arc<[XcpSession]>,
    observations: Arc<[XcpObservation]>,
    summary: XcpDecodeSummary,
}
impl XcpDecodedCapture {
    pub fn from_bytes_with(
        bytes: &[u8],
        name: impl Into<String>,
        catalog: &XcpCatalog,
        include_source_paths: Option<&BTreeSet<String>>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, CaptureError> {
        check(cancelled)?;
        let name = name.into();
        let lower = name.to_ascii_lowercase();
        if !(lower.ends_with(".pcap") || lower.ends_with(".pcapng")) {
            return Err(error(
                "TUNING_PCAP_FORMAT",
                "Choose an M1 XCP .pcap or .pcapng capture.",
            ));
        }
        let source = Arc::new(
            PcapDocument::from_bytes_with(bytes, name, IncompleteTailPolicy::Retain, cancelled)
                .map_err(|e| error(e.code(), e.to_string()))?,
        );
        Self::decode(
            source,
            Arc::new(catalog.clone()),
            include_source_paths,
            cancelled,
        )
    }
    fn decode(
        source: Arc<PcapDocument>,
        catalog: Arc<XcpCatalog>,
        include_source_paths: Option<&BTreeSet<String>>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, CaptureError> {
        reader::read(source, catalog, include_source_paths, cancelled)
    }
    pub fn source(&self) -> &PcapDocument {
        &self.source
    }
    pub fn catalog(&self) -> &XcpCatalog {
        &self.catalog
    }
    pub fn channels(&self) -> &[XcpChannel] {
        &self.channels
    }
    pub fn sessions(&self) -> &[XcpSession] {
        &self.sessions
    }
    pub fn observations(&self) -> &[XcpObservation] {
        &self.observations
    }
    pub fn summary(&self) -> &XcpDecodeSummary {
        &self.summary
    }
    /// Literal native scalar and packet provenance. The transport does not
    /// supply an original per-channel sensor sample index.
    pub fn observation_view(&self, index: usize) -> Result<Value, CaptureError> {
        let row = self.observations.get(index).ok_or_else(|| {
            error(
                "XCP_OBSERVATION_INDEX",
                "Choose an original decoded observation index.",
            )
        })?;
        let channel = &self.channels[row.channel_index];
        let session = &self.sessions[row.session_index];
        let packet = self
            .source
            .packet(row.packet_index)
            .ok_or_else(|| error("XCP_SOURCE", "The original decoded packet is missing."))?;
        let scalar = match channel.native_type.as_str() {
            "f32" => json!(row.value),
            "u32" => json!(row.raw_u32),
            "s32" | "enum" => json!(row.raw_u32 as i32),
            _ => {
                return Err(error(
                    "XCP_STORAGE_UNSUPPORTED",
                    "The immutable decoded channel has an unsupported native type.",
                ));
            }
        };
        let native_timestamp = packet.native_timestamp.map(|value| match value {
            crate::log::pcap::CaptureNativeTimestamp::Classic { seconds, fraction } => {
                json!({"seconds":seconds,"fraction":fraction})
            }
            crate::log::pcap::CaptureNativeTimestamp::PcapNg {
                ticks,
                offset_seconds,
            } => json!({"ticks":ticks,"offset_seconds":offset_seconds}),
        });
        let mut view =
            serde_json::to_value(session).map_err(|e| error("XCP_IDENTITY", e.to_string()))?;
        let fields = json!({"channel_key":channel.source_channel_key,"source_path":channel.source_path,"name":channel.source_path,"unit":channel.raw_unit,"raw_unit":channel.raw_unit,"display_unit":channel.display_unit,"native_type":channel.native_type,"semantic_type":channel.native_type,"value":scalar,"native_value":scalar,"raw_hex":format!("{:08x}",row.raw_u32),"raw_u32":row.raw_u32,"numeric_state":row.numeric_state,"source_validity":match row.source_validity{XcpValidity::Unknown=>"unknown",XcpValidity::Invalid=>"invalid"},"reason":if row.source_validity==XcpValidity::Invalid{Some(format!("Recorded native {}",row.numeric_state))}else{None},"enum_id":channel.enum_id,"address_extension":channel.base,"address":channel.address,"time_seconds_exact":row.time.canonical_fraction(),"packet_index":row.packet_index,"source_record_offset":row.source_record_offset,"native_timestamp":native_timestamp,"timestamp_resolution_exact":row.time.source().resolution.denominator_decimal(),"xcp_counter":row.xcp_counter,"cycle_counter":row.cycle_counter,"daq":row.daq,"odt":row.odt,"ecu_timestamp_raw":row.ecu_timestamp_raw,"entry_index":row.entry_index,"configured_by_packet_index":row.configured_by_packet_index,"daq_mode":row.daq_mode,"source_sha256":self.source.source_hash(),"channel_id":channel.id,"stream_key":channel.stream_key,"sample_index":null,"source_point_id":null});
        view.as_object_mut()
            .expect("Serialized session object")
            .extend(
                fields
                    .as_object()
                    .expect("Literal observation object")
                    .clone(),
            );
        Ok(view)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn datagram(body: &[u8], inbound: bool, counter: u16) -> Vec<u8> {
        let client = [0, 0x11, 0x22, 0x33, 0x44, 0x55];
        let ecu = [0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff];
        let mut result = Vec::new();
        result.extend(if inbound { client } else { ecu });
        result.extend(if inbound { ecu } else { client });
        result.extend([8, 0]);
        let length = 20 + 8 + 4 + body.len();
        result.extend([0x45, 0]);
        result.extend((length as u16).to_be_bytes());
        result.extend([0, 0, 0, 0, 0x40, 0x11, 0, 0]);
        result.extend(if inbound {
            [10, 0, 0, 2, 10, 0, 0, 1]
        } else {
            [10, 0, 0, 1, 10, 0, 0, 2]
        });
        result.extend((if inbound { 5555u16 } else { 40000u16 }).to_be_bytes());
        result.extend((if inbound { 40000u16 } else { 5555u16 }).to_be_bytes());
        result.extend(((8 + 4 + body.len()) as u16).to_be_bytes());
        result.extend([0, 0]);
        result.extend((body.len() as u16).to_le_bytes());
        result.extend(counter.to_be_bytes());
        result.extend(body);
        result
    }
    fn capture(packets: &[Vec<u8>]) -> Vec<u8> {
        let mut data = vec![0xd4, 0xc3, 0xb2, 0xa1, 2, 0, 4, 0];
        data.extend([0; 8]);
        data.extend(65535u32.to_le_bytes());
        data.extend(1u32.to_le_bytes());
        for (index, payload) in packets.iter().enumerate() {
            data.extend(1u32.to_le_bytes());
            data.extend((index as u32).to_le_bytes());
            data.extend((payload.len() as u32).to_le_bytes());
            data.extend((payload.len() as u32).to_le_bytes());
            data.extend(payload);
        }
        data
    }
    fn setup() -> Vec<Vec<u8>> {
        vec![
            datagram(&[0xff, 0], false, 1),
            datagram(&[0xe2, 0, 0, 2, 0, 0], false, 2),
            datagram(&[0xe1, 0xff, 1, 0, 0, 0, 1, 0], false, 3),
            datagram(&[0xe0, 0, 0, 2, 0, 1, 1, 0], false, 4),
        ]
    }
    fn dto(bits: u32) -> Vec<u8> {
        let mut data = vec![0, 3, 0, 2, 0, 0, 0x30, 0x39];
        data.extend(bits.to_be_bytes());
        datagram(&data, true, 77)
    }
    fn catalog() -> XcpCatalog {
        super::super::tests::parse(
            &super::super::tests::definition(),
            &super::super::tests::a2l(),
        )
        .unwrap()
    }
    #[test]
    fn observed_daq_configuration_is_required_and_original_native_words_and_packet_coordinates_are_retained()
     {
        let mut packets = setup();
        packets.push(dto(600f32.to_bits()));
        let bytes = capture(&packets);
        let parsed =
            XcpDecodedCapture::from_bytes_with(&bytes, "SYNTHETIC.pcap", &catalog(), None, &|| {
                false
            })
            .unwrap();
        assert_eq!(parsed.source().source_bytes(), bytes);
        assert_eq!(parsed.observations().len(), 1);
        let row = &parsed.observations()[0];
        assert_eq!(row.native_value(), Some(600.0));
        assert_eq!(row.raw_u32(), 600f32.to_bits());
        assert_eq!(row.packet_index(), 4);
        assert_eq!(row.time().canonical_fraction(), "250001/250000");
        assert_eq!(row.xcp_counter(), 77);
        assert_eq!(row.ecu_timestamp_raw(), 12345);
        assert_eq!(row.configured_by_packet_index(), 2);
        assert_eq!(row.source_validity(), XcpValidity::Unknown);
        assert_eq!(
            parsed.channels()[row.channel_index()].source_path,
            "Engine.Speed"
        );
        assert_eq!(parsed.channels()[row.channel_index()].raw_unit, "deg/s");
        assert_eq!(parsed.channels()[row.channel_index()].display_unit, "rpm");
        assert_eq!(parsed.summary().session_count, 1);
        assert!(parsed.summary().complete_scan);
    }
    fn read(packets: &[Vec<u8>]) -> Result<XcpDecodedCapture, CaptureError> {
        XcpDecodedCapture::from_bytes_with(
            &capture(packets),
            "SYNTHETIC.pcap",
            &catalog(),
            None,
            &|| false,
        )
    }
    #[test]
    fn missing_configuration_reconnect_reconfiguration_and_disconnect_never_borrow_another_session()
    {
        let mut packets = vec![dto(1f32.to_bits())];
        packets.extend(setup());
        packets.push(dto(2f32.to_bits()));
        let parsed = read(&packets).unwrap();
        assert_eq!(parsed.observations().len(), 1);
        assert_eq!(
            parsed.summary().diagnostic_counts["XCP_DTO_CONFIGURATION_MISSING"],
            1
        );
        assert_eq!(
            parsed.sessions()[parsed.observations()[0].session_index()].session_index,
            1
        );
        let mut packets = setup();
        packets.push(dto(1f32.to_bits()));
        packets.extend(setup());
        packets.push(dto(2f32.to_bits()));
        let parsed = read(&packets).unwrap();
        assert_eq!(parsed.observations().len(), 2);
        assert_eq!(parsed.channels().len(), 1);
        let a = &parsed.sessions()[parsed.observations()[0].session_index()];
        let b = &parsed.sessions()[parsed.observations()[1].session_index()];
        assert_eq!(a.ecu_key, b.ecu_key);
        assert_ne!(a.session_key, b.session_key);
        assert_eq!(
            b.session_reason,
            "observed-reconnect-or-daq-reconfiguration"
        );
        let mut packets = setup();
        packets.extend([
            dto(1f32.to_bits()),
            datagram(&[0xfe], false, 88),
            dto(2f32.to_bits()),
        ]);
        packets.extend(setup());
        packets.push(dto(3f32.to_bits()));
        let parsed = read(&packets).unwrap();
        assert_eq!(parsed.observations().len(), 2);
        assert_eq!(parsed.observations()[1].native_value(), Some(3.0));
        assert_eq!(
            parsed.summary().diagnostic_counts["XCP_DTO_AFTER_DISCONNECT"],
            1
        );
    }
    #[test]
    fn endpoint_client_port_and_recorded_interfaces_are_part_of_configuration_identity() {
        let mut packets = setup();
        let mut other_ecu = dto(1f32.to_bits());
        other_ecu[29] = 3;
        let mut other_client = dto(2f32.to_bits());
        other_client[36..38].copy_from_slice(&40001u16.to_be_bytes());
        packets.extend([other_ecu, other_client, dto(3f32.to_bits())]);
        let parsed = read(&packets).unwrap();
        assert_eq!(parsed.observations().len(), 1);
        assert_eq!(parsed.observations()[0].native_value(), Some(3.0));
        assert_eq!(
            parsed.summary().diagnostic_counts["XCP_DTO_CONFIGURATION_MISSING"],
            2
        );
        let mut packets = setup();
        packets.push(dto(1f32.to_bits()));
        let mut additional = setup();
        for packet in &mut additional {
            packet[34..36].copy_from_slice(&40001u16.to_be_bytes());
        }
        let mut inbound = dto(2f32.to_bits());
        inbound[36..38].copy_from_slice(&40001u16.to_be_bytes());
        additional.push(inbound);
        packets.extend(additional);
        let parsed = read(&packets).unwrap();
        assert_eq!(parsed.channels().len(), 1);
        let a = &parsed.sessions()[parsed.observations()[0].session_index()];
        let b = &parsed.sessions()[parsed.observations()[1].session_index()];
        assert_eq!(a.ecu_key, b.ecu_key);
        assert_ne!(a.flow_key, b.flow_key);
        assert_ne!(a.session_key, b.session_key);
    }
    #[test]
    fn native_nonfinite_words_remain_invalid_and_integer_words_keep_their_declared_type() {
        for (word, state) in [
            (0x7fc01234, "nan"),
            (0x7f800000, "positive-infinity"),
            (0xff800000, "negative-infinity"),
        ] {
            let mut packets = setup();
            packets.push(dto(word));
            let parsed = read(&packets).unwrap();
            let row = &parsed.observations()[0];
            assert_eq!(row.native_value(), None);
            assert_eq!(row.raw_u32(), word);
            assert_eq!(row.source_validity(), XcpValidity::Invalid);
            assert_eq!(row.numeric_state(), state);
        }
        for (kind, expected) in [("s32", -1.0), ("u32", 4294967295.0)] {
            let def = super::super::tests::definition()
                .replace("Type=\"f32\"", &format!("Type=\"{kind}\""));
            let cat = super::super::tests::parse(&def, &super::super::tests::a2l()).unwrap();
            let mut packets = setup();
            packets.push(dto(u32::MAX));
            let parsed = XcpDecodedCapture::from_bytes_with(
                &capture(&packets),
                "SYNTHETIC.pcap",
                &cat,
                None,
                &|| false,
            )
            .unwrap();
            assert_eq!(parsed.observations()[0].native_value(), Some(expected));
            assert_eq!(parsed.observations()[0].numeric_state(), "integer");
            assert_eq!(parsed.channels()[0].native_type, kind);
            assert_eq!(parsed.channels()[0].raw_unit, "deg/s");
        }
    }
    #[test]
    fn malformed_setup_rejected_setup_and_dto_length_errors_do_not_publish_partial_values() {
        let mut cases = Vec::new();
        cases.push((
            vec![datagram(&[0xe1, 0xff, 1, 0, 0, 0, 1, 0], false, 1)],
            "XCP_WRITE_DAQ_POINTER",
        ));
        cases.push((
            vec![datagram(&[0xe2, 0, 0, 2, 0], false, 1)],
            "XCP_COMMAND_LENGTH",
        ));
        let mut packets = setup();
        packets.push(datagram(&[0xfe, 0x20], true, 88));
        cases.push((packets, "XCP_DAQ_ERROR_RESPONSE"));
        let mut packets = setup();
        let mut body = vec![0, 3, 0, 2, 0, 0, 0, 1];
        body.extend(1f32.to_bits().to_be_bytes());
        body.push(0);
        packets.push(datagram(&body, true, 88));
        cases.push((packets, "XCP_DTO_PAYLOAD_LENGTH"));
        let packets = vec![
            datagram(&[0xe2, 0, 0, 2, 0, 2], false, 1),
            datagram(&[0xe1, 0xff, 1, 0, 0, 0, 1, 0], false, 2),
            dto(1f32.to_bits()),
        ];
        cases.push((packets, "XCP_ODT_ENTRY_GAP"));
        let packets = vec![
            datagram(&[0xe2, 0, 0, 2, 0, 0], false, 1),
            datagram(&[0xe1, 0, 1, 0, 0, 0, 1, 0], false, 2),
        ];
        cases.push((packets, "XCP_BIT_OFFSET_UNSUPPORTED"));
        for (packets, code) in cases {
            assert_eq!(read(&packets).err().unwrap().code, code);
        }
        let mut packets = setup();
        packets.extend([
            datagram(&[0xf0], false, 88),
            datagram(&[0xfe, 0x20], true, 89),
            dto(1f32.to_bits()),
        ]);
        let parsed = read(&packets).unwrap();
        assert_eq!(parsed.observations().len(), 1);
        assert_eq!(
            parsed.summary().diagnostic_counts["XCP_QUERY_ERROR_RESPONSE"],
            1
        );
        let mut bytes = capture(&setup());
        let captured = u32::from_le_bytes(bytes[32..36].try_into().unwrap());
        bytes[36..40].copy_from_slice(&(captured + 1).to_le_bytes());
        assert_eq!(
            XcpDecodedCapture::from_bytes_with(&bytes, "SYNTHETIC.pcap", &catalog(), None, &|| {
                false
            })
            .err()
            .unwrap()
            .code,
            "XCP_CAPTURE_TRUNCATED"
        );
    }
    #[test]
    fn ambiguity_unsupported_words_path_selection_and_cancellation_are_explicit() {
        let mut packets = setup();
        packets.push(dto(1f32.to_bits()));
        let bytes = capture(&packets);
        let empty = BTreeSet::new();
        let parsed = XcpDecodedCapture::from_bytes_with(
            &bytes,
            "SYNTHETIC.pcap",
            &catalog(),
            Some(&empty),
            &|| false,
        )
        .unwrap();
        assert!(parsed.observations().is_empty());
        assert_eq!(parsed.summary().dto_count, 1);
        assert!(parsed.summary().complete_scan);
        let bad = super::super::tests::definition().replace("Type=\"f32\"", "Type=\"f64\"");
        let cat = super::super::tests::parse(&bad, &super::super::tests::a2l()).unwrap();
        let parsed =
            XcpDecodedCapture::from_bytes_with(&bytes, "SYNTHETIC.pcap", &cat, None, &|| false)
                .unwrap();
        assert!(parsed.observations().is_empty());
        assert_eq!(
            parsed.summary().diagnostic_counts["XCP_STORAGE_UNSUPPORTED"],
            1
        );
        let duplicated=super::super::tests::definition().replace("</Items></Synthetic.Group>","<Synthetic.Value Name=\"Other\"><Properties><Value Type=\"f32\"><Address Base=\"0\" Offset=\"256\"/></Value></Properties></Synthetic.Value></Items></Synthetic.Group>");
        let cat = super::super::tests::parse(&duplicated, &super::super::tests::a2l()).unwrap();
        let parsed =
            XcpDecodedCapture::from_bytes_with(&bytes, "SYNTHETIC.pcap", &cat, None, &|| false)
                .unwrap();
        assert!(parsed.observations().is_empty());
        assert_eq!(
            parsed.summary().diagnostic_counts["XCP_ADDRESS_AMBIGUOUS"],
            1
        );
        assert_eq!(
            XcpDecodedCapture::from_bytes_with(&bytes, "SYNTHETIC.pcap", &catalog(), None, &|| {
                true
            })
            .err()
            .unwrap()
            .code,
            "PCAP_CANCELLED"
        );
        assert_eq!(
            XcpDecodedCapture::from_bytes_with(&bytes, "SYNTHETIC.csv", &catalog(), None, &|| {
                false
            })
            .err()
            .unwrap()
            .code,
            "TUNING_PCAP_FORMAT"
        );
    }
}
