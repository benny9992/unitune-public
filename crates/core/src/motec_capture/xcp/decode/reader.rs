//! Observed control state only. No channel layout is guessed from DTO values.
use super::*;
use crate::log::pcap::CapturePacket;
use std::net::{Ipv4Addr, Ipv6Addr};
const MAX_FLOWS: usize = 4096;
const MAX_DAQ_ENTRIES: usize = 65_536;
const RECONFIGURE: &[u8] = &[0xff, 0xe3, 0xe2, 0xe1, 0xe0, 0xd6, 0xd5, 0xd4, 0xd3];
struct Udp<'a> {
    source_ip: String,
    destination_ip: String,
    source_mac: String,
    destination_mac: String,
    source_port: u16,
    destination_port: u16,
    vlans: Vec<u16>,
    payload: &'a [u8],
}
fn u16be(bytes: &[u8], at: usize) -> u16 {
    u16::from_be_bytes(bytes[at..at + 2].try_into().expect("Checked binary span"))
}
fn u32be(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(bytes[at..at + 4].try_into().expect("Checked binary span"))
}
fn require(condition: bool, code: &'static str, message: &str) -> Result<(), CaptureError> {
    if condition {
        Ok(())
    } else {
        Err(error(code, message))
    }
}
fn udp<'a>(
    packet: &'a CapturePacket,
    cancelled: &dyn Fn() -> bool,
) -> Result<Option<Udp<'a>>, CaptureError> {
    let raw = &packet.payload;
    if raw.len() < 14 {
        return Ok(None);
    }
    let mut cursor = 14;
    let mut ether = u16be(raw, 12);
    let mut vlans = Vec::new();
    while matches!(ether, 0x8100 | 0x88a8 | 0x9100) {
        check(cancelled)?;
        if raw.len() < cursor + 4 {
            return Ok(None);
        }
        if vlans.len() >= 4096 {
            return Err(error(
                "XCP_VLAN_LIMIT",
                "The native XCP endpoint exceeds4096 recorded VLAN tags.",
            ));
        }
        vlans.push(u16be(raw, cursor) & 0xfff);
        ether = u16be(raw, cursor + 2);
        cursor += 4;
    }
    let (udp_offset, end, source_ip, destination_ip) = match ether {
        0x0800 => {
            if raw.len() < cursor + 20 || raw[cursor] >> 4 != 4 {
                return Ok(None);
            }
            let ihl = usize::from(raw[cursor] & 15) * 4;
            if ihl < 20 || raw[cursor + 9] != 17 || u16be(raw, cursor + 6) & 0x3fff != 0 {
                return Ok(None);
            }
            let source =
                Ipv4Addr::from(<[u8; 4]>::try_from(&raw[cursor + 12..cursor + 16]).unwrap())
                    .to_string();
            let destination =
                Ipv4Addr::from(<[u8; 4]>::try_from(&raw[cursor + 16..cursor + 20]).unwrap())
                    .to_string();
            (
                cursor + ihl,
                cursor + usize::from(u16be(raw, cursor + 2)),
                source,
                destination,
            )
        }
        0x86dd => {
            if raw.len() < cursor + 40 || raw[cursor] >> 4 != 6 || raw[cursor + 6] != 17 {
                return Ok(None);
            }
            let source =
                Ipv6Addr::from(<[u8; 16]>::try_from(&raw[cursor + 8..cursor + 24]).unwrap())
                    .to_string();
            let destination =
                Ipv6Addr::from(<[u8; 16]>::try_from(&raw[cursor + 24..cursor + 40]).unwrap())
                    .to_string();
            (
                cursor + 40,
                cursor + 40 + usize::from(u16be(raw, cursor + 4)),
                source,
                destination,
            )
        }
        _ => return Ok(None),
    };
    if udp_offset + 8 > end || end > raw.len() {
        return Ok(None);
    }
    let length = usize::from(u16be(raw, udp_offset + 4));
    if length < 8 || udp_offset + length > end {
        return Ok(None);
    }
    let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    Ok(Some(Udp {
        source_ip,
        destination_ip,
        source_mac: hex(&raw[6..12]),
        destination_mac: hex(&raw[..6]),
        source_port: u16be(raw, udp_offset),
        destination_port: u16be(raw, udp_offset + 2),
        vlans,
        payload: &raw[udp_offset + 8..udp_offset + length],
    }))
}
#[derive(Clone)]
struct Entry {
    size: usize,
    base: u8,
    address: u32,
    packet: usize,
}
#[derive(Clone)]
struct ValuePlan {
    offset: usize,
    catalog_index: usize,
    entry_index: usize,
    packet: usize,
}
struct Plan {
    bytes: usize,
    values: Vec<ValuePlan>,
    diagnostics: Vec<&'static str>,
    mode: Option<XcpDaqMode>,
}
struct Dto<'a> {
    packet: &'a CapturePacket,
    body: &'a [u8],
    session_index: usize,
    time: Arc<PacketTime>,
    counter: u16,
    cycle: u8,
    daq: u16,
    odt: u8,
    ecu_time: u32,
}
struct Flow {
    config: BTreeMap<(u16, u8), BTreeMap<usize, Entry>>,
    config_count: usize,
    plans: BTreeMap<(u16, u8), Arc<Plan>>,
    pointer: Option<(u16, u8, usize)>,
    modes: BTreeMap<u16, XcpDaqMode>,
    closed: bool,
    dtos: usize,
    frames: usize,
    pending: Option<u8>,
    session: usize,
}
impl Flow {
    fn new(session: usize) -> Self {
        Self {
            config: BTreeMap::new(),
            config_count: 0,
            plans: BTreeMap::new(),
            pointer: None,
            modes: BTreeMap::new(),
            closed: false,
            dtos: 0,
            frames: 0,
            pending: None,
            session,
        }
    }
    fn retire_plans(&mut self, daq: u16) {
        let keys = self
            .plans
            .range((daq, 0)..=(daq, u8::MAX))
            .map(|(key, _)| *key)
            .collect::<Vec<_>>();
        for key in keys {
            self.plans.remove(&key);
        }
    }
    fn remove_daq(&mut self, daq: u16) {
        let keys = self
            .config
            .range((daq, 0)..=(daq, u8::MAX))
            .map(|(key, _)| *key)
            .collect::<Vec<_>>();
        for key in keys {
            self.config_count -= self.config.remove(&key).expect("Observed DAQ key").len();
        }
        self.modes.remove(&daq);
        self.retire_plans(daq);
    }
}
struct Decoder<'a> {
    source: Arc<PcapDocument>,
    catalog: Arc<XcpCatalog>,
    included: Option<&'a BTreeSet<String>>,
    cancelled: &'a dyn Fn() -> bool,
    flows: BTreeMap<String, Flow>,
    epochs: BTreeMap<String, u64>,
    sessions: Vec<XcpSession>,
    channels: Vec<XcpChannel>,
    channel_index: BTreeMap<(String, String), usize>,
    observations: Vec<XcpObservation>,
    summary: XcpDecodeSummary,
    metadata_bytes: usize,
}
pub(super) fn read<'a>(
    source: Arc<PcapDocument>,
    catalog: Arc<XcpCatalog>,
    included: Option<&'a BTreeSet<String>>,
    cancelled: &'a dyn Fn() -> bool,
) -> Result<XcpDecodedCapture, CaptureError> {
    let mut decoder = Decoder {
        source,
        catalog,
        included,
        cancelled,
        flows: BTreeMap::new(),
        epochs: BTreeMap::new(),
        sessions: Vec::new(),
        channels: Vec::new(),
        channel_index: BTreeMap::new(),
        observations: Vec::new(),
        summary: XcpDecodeSummary::default(),
        metadata_bytes: 0,
    };
    for index in 0..decoder.source.summary().packet_count {
        check(cancelled)?;
        let packet = decoder
            .source
            .packet(index)
            .ok_or_else(|| error("XCP_SOURCE", "An immutable source packet is missing."))?;
        decoder.packet(&packet)?;
    }
    require(
        decoder.summary.xcp_frame_count > 0,
        "XCP_TRAFFIC_NOT_FOUND",
        "No XCP traffic was found on the reviewed service port.",
    )?;
    require(
        decoder.source.summary().complete_scan,
        "PCAP_INCOMPLETE_SCAN",
        "The packet source did not complete its scan.",
    )?;
    require(
        decoder
            .channels
            .iter()
            .map(|c| c.sample_count)
            .sum::<usize>()
            == decoder.observations.len(),
        "XCP_SOURCE",
        "Complete native observation counts disagree; no prefix is published.",
    )?;
    check(cancelled)?;
    decoder.summary.complete_scan = true;
    decoder.summary.semantic_sample_count = decoder.observations.len();
    decoder.summary.session_count = decoder.sessions.len();
    Ok(XcpDecodedCapture {
        source: decoder.source,
        catalog: decoder.catalog,
        channels: decoder.channels.into(),
        sessions: decoder.sessions.into(),
        observations: decoder.observations.into(),
        summary: decoder.summary,
    })
}
impl Decoder<'_> {
    fn diagnostic(&mut self, code: &'static str) {
        *self
            .summary
            .diagnostic_counts
            .entry(code.into())
            .or_default() += 1;
    }
    fn charge(&mut self, amount: usize) -> Result<(), CaptureError> {
        self.metadata_bytes = self.metadata_bytes.saturating_add(amount);
        require(
            self.metadata_bytes <= 16 * 1024 * 1024,
            "XCP_METADATA_LIMIT",
            "Complete XCP endpoint/channel metadata exceeds16MiB; no prefix is published.",
        )
    }
    fn flow_key(
        &self,
        packet: &CapturePacket,
        udp: &Udp<'_>,
        inbound: bool,
    ) -> Result<(String, XcpSession), CaptureError> {
        let (client_ip, ecu_ip, client_mac, ecu_mac, client_port, service_port) = if inbound {
            (
                &udp.destination_ip,
                &udp.source_ip,
                &udp.destination_mac,
                &udp.source_mac,
                udp.destination_port,
                udp.source_port,
            )
        } else {
            (
                &udp.source_ip,
                &udp.destination_ip,
                &udp.source_mac,
                &udp.destination_mac,
                udp.source_port,
                udp.destination_port,
            )
        };
        let ecu_key = serde_json::to_string(&json!([
            packet.section_index,
            packet.interface_id,
            udp.vlans,
            ecu_ip,
            ecu_mac,
            service_port
        ]))
        .map_err(|e| error("XCP_IDENTITY", e.to_string()))?;
        let flow_key = serde_json::to_string(&json!([
            packet.section_index,
            packet.interface_id,
            udp.vlans,
            ecu_ip,
            ecu_mac,
            service_port,
            client_ip,
            client_mac,
            client_port
        ]))
        .map_err(|e| error("XCP_IDENTITY", e.to_string()))?;
        let session = XcpSession {
            ecu_key,
            flow_key: flow_key.clone(),
            session_key: String::new(),
            session_index: 0,
            session_reason: "first-observed-xcp-frame",
            client_ip: client_ip.clone(),
            ecu_ip: ecu_ip.clone(),
            client_port,
            service_port,
            client_mac: client_mac.clone(),
            ecu_mac: ecu_mac.clone(),
            section_index: packet.section_index,
            interface_id: packet.interface_id,
            vlan_ids: udp.vlans.clone(),
        };
        Ok((flow_key, session))
    }
    fn new_flow(
        &mut self,
        key: &str,
        mut session: XcpSession,
        reason: &'static str,
    ) -> Result<(), CaptureError> {
        require(
            self.sessions.len() < MAX_XCP_SESSIONS,
            "XCP_SESSION_LIMIT",
            "The complete source exceeds65536 XCP sessions; no prefix is published.",
        )?;
        require(
            self.flows.len() < MAX_FLOWS || self.flows.contains_key(key),
            "XCP_FLOW_LIMIT",
            "The complete source exceeds4096 XCP endpoint flows; no prefix is published.",
        )?;
        let epoch = self.epochs.entry(key.into()).or_default();
        session.session_index = *epoch;
        *epoch += 1;
        session.session_key = format!("{key}:session:{}", session.session_index);
        session.session_reason = reason;
        self.charge(
            serde_json::to_vec(&session)
                .map_err(|e| error("XCP_IDENTITY", e.to_string()))?
                .len(),
        )?;
        let index = self.sessions.len();
        self.sessions.push(session);
        self.flows.insert(key.into(), Flow::new(index));
        Ok(())
    }
    fn packet(&mut self, packet: &CapturePacket) -> Result<(), CaptureError> {
        if packet.link_type != 1 {
            self.diagnostic("XCP_LINK_TYPE_UNSUPPORTED");
            return Ok(());
        }
        require(
            packet.captured_length == packet.original_length as usize,
            "XCP_CAPTURE_TRUNCATED",
            "A snapshot-truncated packet cannot supply complete XCP observations.",
        )?;
        let Some(udp) = udp(packet, self.cancelled)? else {
            return Ok(());
        };
        let outbound = udp.destination_port == 5555 && udp.source_port != 5555;
        let inbound = udp.source_port == 5555 && udp.destination_port != 5555;
        if !outbound && !inbound {
            return Ok(());
        }
        let raw = udp.payload;
        require(
            raw.len() >= 5
                && usize::from(u16::from_le_bytes(raw[..2].try_into().unwrap())) == raw.len() - 4,
            "XCP_ETHERNET_FRAME",
            "The recorded XCP-on-Ethernet UDP length is invalid.",
        )?;
        let body = &raw[4..];
        let command = body[0];
        let counter = u16be(raw, 2);
        self.summary.xcp_frame_count += 1;
        let (key, session) = self.flow_key(packet, &udp, inbound)?;
        let reason = match self.flows.get(&key) {
            None => Some("first-observed-xcp-frame"),
            Some(flow)
                if outbound
                    && (flow.closed
                        || (command == 0xff && flow.frames > 0)
                        || (flow.dtos > 0 && RECONFIGURE.contains(&command))) =>
            {
                Some("observed-reconnect-or-daq-reconfiguration")
            }
            _ => None,
        };
        if let Some(reason) = reason {
            self.new_flow(&key, session, reason)?;
        }
        let flow = self.flows.get_mut(&key).expect("Observed flow");
        flow.frames += 1;
        if outbound {
            flow.pending = Some(command);
            let required = match command {
                0xe3 | 0xd7 => Some(4),
                0xe2 => Some(6),
                0xe1 | 0xe0 => Some(8),
                _ => None,
            };
            require(
                required.is_none_or(|size| size == body.len()),
                "XCP_COMMAND_LENGTH",
                "An observed DAQ command has the wrong length.",
            )?;
            match command {
                0xfe => flow.closed = true,
                0xd6 => {
                    flow.pointer = None;
                    flow.config.clear();
                    flow.config_count = 0;
                    flow.modes.clear();
                    flow.plans.clear();
                }
                0xe3 => {
                    let daq = u16be(body, 2);
                    flow.pointer = None;
                    flow.remove_daq(daq);
                }
                0xe2 => flow.pointer = Some((u16be(body, 2), body[4], usize::from(body[5]))),
                0xe1 => {
                    require(
                        flow.pointer.is_some() && body[2] > 0,
                        "XCP_WRITE_DAQ_POINTER",
                        "WRITE_DAQ requires an observed pointer and nonzero size.",
                    )?;
                    require(
                        body[1] == 0xff,
                        "XCP_BIT_OFFSET_UNSUPPORTED",
                        "Bit-addressed XCP DAQ entries are not supported.",
                    )?;
                    let (daq, odt, entry) = flow.pointer.unwrap();
                    require(
                        flow.config_count < MAX_DAQ_ENTRIES
                            || flow
                                .config
                                .get(&(daq, odt))
                                .is_some_and(|m| m.contains_key(&entry)),
                        "XCP_DAQ_LIMIT",
                        "An active flow exceeds65536 observed DAQ entries.",
                    )?;
                    let previous = flow.config.entry((daq, odt)).or_default().insert(
                        entry,
                        Entry {
                            size: usize::from(body[2]) * 4,
                            base: body[3],
                            address: u32be(body, 4),
                            packet: packet.packet_index,
                        },
                    );
                    if previous.is_none() {
                        flow.config_count += 1;
                    }
                    flow.plans.remove(&(daq, odt));
                    flow.pointer = Some((daq, odt, entry + 1));
                }
                0xe0 => {
                    let daq = u16be(body, 2);
                    flow.modes.insert(
                        daq,
                        XcpDaqMode {
                            mode: body[1],
                            event: u16be(body, 4),
                            prescaler: body[6],
                            priority: body[7],
                            configured_by_packet_index: packet.packet_index,
                        },
                    );
                    flow.retire_plans(daq);
                }
                _ => {}
            }
            return Ok(());
        }
        if command >= 0xfc {
            if command == 0xfe {
                require(
                    !flow
                        .pending
                        .is_some_and(|command| RECONFIGURE.contains(&command)),
                    "XCP_DAQ_ERROR_RESPONSE",
                    "The recorded ECU rejected an XCP DAQ setup command.",
                )?;
                flow.pending = None;
                self.diagnostic("XCP_QUERY_ERROR_RESPONSE");
            } else {
                flow.pending = None;
            }
            return Ok(());
        }
        if flow.closed {
            self.diagnostic("XCP_DTO_AFTER_DISCONNECT");
            return Ok(());
        }
        require(
            body.len() >= 8,
            "XCP_DTO_HEADER_LENGTH",
            "The DTO lacks its eight-byte identification/timestamp header.",
        )?;
        flow.dtos += 1;
        self.summary.dto_count += 1;
        let odt = body[0];
        let cycle = body[1];
        let daq = u16be(body, 2);
        let ecu_time = u32be(body, 4);
        let entries = flow.config.get(&(daq, odt));
        let Some(entries) = entries.filter(|m| !m.is_empty()) else {
            self.diagnostic("XCP_DTO_CONFIGURATION_MISSING");
            return Ok(());
        };
        let plan = if let Some(plan) = flow.plans.get(&(daq, odt)) {
            Arc::clone(plan)
        } else {
            let plan = Arc::new(compile(
                entries,
                flow.modes.get(&daq),
                &self.catalog,
                self.included,
                self.cancelled,
            )?);
            flow.plans.insert((daq, odt), Arc::clone(&plan));
            self.summary.compiled_daq_plan_count += 1;
            plan
        };
        let session_index = flow.session;
        require(
            body.len() - 8 == plan.bytes,
            "XCP_DTO_PAYLOAD_LENGTH",
            "DTO bytes differ from the observed DAQ setup.",
        )?;
        let time = Arc::new(PacketTime::from_timestamp(
            packet.timestamp.as_ref().ok_or_else(|| {
                error(
                    "XCP_TIMESTAMP_REQUIRED",
                    "A configured XCP DTO has no recorded packet timestamp.",
                )
            })?,
        )?);
        for diagnostic in &plan.diagnostics {
            self.diagnostic(diagnostic);
        }
        let dto = Dto {
            packet,
            body,
            session_index,
            time,
            counter,
            cycle,
            daq,
            odt,
            ecu_time,
        };
        for value in &plan.values {
            check(self.cancelled)?;
            self.observation(&dto, value, &plan)?;
        }
        Ok(())
    }
    fn observation(
        &mut self,
        dto: &Dto<'_>,
        value: &ValuePlan,
        plan: &Plan,
    ) -> Result<(), CaptureError> {
        let packet = dto.packet;
        let body = dto.body;
        let session_index = dto.session_index;
        require(
            self.observations.len() < MAX_XCP_OBSERVATIONS,
            "XCP_OBSERVATION_LIMIT",
            "The complete native XCP source exceeds1000000 observations; no prefix is published.",
        )?;
        let entry = &self.catalog.entries[value.catalog_index];
        let candidate = &entry.candidates[0];
        let source_channel_key =
            format!("{}:{}:{}", entry.base, entry.offset, candidate.source_path);
        let session = &self.sessions[session_index];
        let stream = crate::offline_file::hash(&super::super::super::legacy_canonical_json(
            &json!({"ecu_key":session.ecu_key,"section_index":session.section_index,"interface_id":session.interface_id}),
        )?);
        let channel_key = (stream.clone(), source_channel_key.clone());
        let channel_index = if let Some(index) = self.channel_index.get(&channel_key) {
            *index
        } else {
            require(
                self.channels.len() < MAX_XCP_CHANNELS,
                "XCP_CHANNEL_LIMIT",
                "The complete native XCP source exceeds16384 channels; no prefix is published.",
            )?;
            let channel = XcpChannel {
                id: format!(
                    "pcap:{}:{}:channel:{}",
                    self.source.source_hash(),
                    self.catalog.package_sha256,
                    self.channels.len()
                ),
                source_channel_key: source_channel_key.clone(),
                source_path: candidate.source_path.clone(),
                stream_key: stream.clone(),
                legacy_id: format!("pcap:{stream}:{source_channel_key}"),
                native_type: candidate.semantic_type.clone(),
                raw_unit: candidate.raw_unit.clone(),
                display_unit: if candidate.display_unit.is_empty() {
                    candidate.raw_unit.clone()
                } else {
                    candidate.display_unit.clone()
                },
                enum_id: candidate.enum_id,
                base: entry.base,
                address: entry.offset,
                sample_count: 0,
            };
            let index = self.channels.len();
            self.charge(
                serde_json::to_vec(&channel)
                    .map_err(|e| error("XCP_IDENTITY", e.to_string()))?
                    .len(),
            )?;
            self.channels.push(channel);
            self.channel_index.insert(channel_key, index);
            index
        };
        let channel = &mut self.channels[channel_index];
        channel.sample_count += 1;
        let word = u32be(body, value.offset);
        let kind = channel.native_type.as_str();
        let native = match kind {
            "f32" => f64::from(f32::from_bits(word)),
            "s32" | "enum" => f64::from(word as i32),
            "u32" => f64::from(word),
            _ => {
                return Err(error(
                    "XCP_STORAGE_UNSUPPORTED",
                    "A compiled plan contains an unsupported native scalar type.",
                ));
            }
        };
        let (numeric_state, validity, native) = if !native.is_finite() {
            (
                if native.is_nan() {
                    "nan"
                } else if native > 0.0 {
                    "positive-infinity"
                } else {
                    "negative-infinity"
                },
                XcpValidity::Invalid,
                None,
            )
        } else {
            (
                if kind == "f32" { "finite" } else { "integer" },
                XcpValidity::Unknown,
                Some(native),
            )
        };
        self.observations.push(XcpObservation {
            channel_index,
            session_index,
            time: Arc::clone(&dto.time),
            packet_index: packet.packet_index,
            source_record_offset: packet.source_record_offset,
            raw_u32: word,
            value: native,
            source_validity: validity,
            numeric_state,
            xcp_counter: dto.counter,
            cycle_counter: dto.cycle,
            daq: dto.daq,
            odt: dto.odt,
            ecu_timestamp_raw: dto.ecu_time,
            entry_index: value.entry_index,
            configured_by_packet_index: value.packet,
            daq_mode: plan.mode.clone(),
        });
        Ok(())
    }
}
fn compile(
    entries: &BTreeMap<usize, Entry>,
    mode: Option<&XcpDaqMode>,
    catalog: &XcpCatalog,
    included: Option<&BTreeSet<String>>,
    cancelled: &dyn Fn() -> bool,
) -> Result<Plan, CaptureError> {
    require(
        entries.keys().copied().eq(0..entries.len()),
        "XCP_ODT_ENTRY_GAP",
        "Observed ODT entries are not contiguous from zero.",
    )?;
    let mut values = Vec::new();
    let mut diagnostics = Vec::new();
    let mut cursor = 8usize;
    for (entry_index, entry) in entries {
        check(cancelled)?;
        let start = u64::from(entry.address);
        let end = start + entry.size as u64;
        let mut any = false;
        let first = catalog
            .entries
            .partition_point(|row| (row.base, u64::from(row.offset)) < (entry.base, start));
        for (index, address) in catalog
            .entries
            .iter()
            .enumerate()
            .skip(first)
            .take_while(|(_, row)| row.base == entry.base && u64::from(row.offset) < end)
        {
            check(cancelled)?;
            any = true;
            let candidates = &address.candidates;
            if included
                .is_some_and(|paths| !candidates.iter().any(|c| paths.contains(&c.source_path)))
            {
                continue;
            }
            if candidates.len() != 1 {
                diagnostics.push("XCP_ADDRESS_AMBIGUOUS");
                continue;
            }
            let candidate = &candidates[0];
            if included.is_some_and(|paths| !paths.contains(&candidate.source_path)) {
                continue;
            }
            if !matches!(
                candidate.semantic_type.as_str(),
                "f32" | "s32" | "u32" | "enum"
            ) || candidate.storage_bytes != Some(4)
                || u64::from(address.offset) + 4 > end
            {
                diagnostics.push("XCP_STORAGE_UNSUPPORTED");
                continue;
            }
            values.push(ValuePlan {
                offset: cursor + (u64::from(address.offset) - start) as usize,
                catalog_index: index,
                entry_index: *entry_index,
                packet: entry.packet,
            });
        }
        if !any {
            diagnostics.push("XCP_ADDRESS_RANGE_NOT_IN_CATALOG");
        }
        cursor = cursor
            .checked_add(entry.size)
            .filter(|n| *n <= 16 * 1024 * 1024)
            .ok_or_else(|| {
                error(
                    "XCP_DAQ_LIMIT",
                    "Observed DAQ payload exceeds the native packet bound.",
                )
            })?;
    }
    Ok(Plan {
        bytes: cursor - 8,
        values,
        diagnostics,
        mode: mode.cloned(),
    })
}
