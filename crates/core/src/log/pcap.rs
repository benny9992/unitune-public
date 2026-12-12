//! Immutable PCAP/PCAPNG packet evidence. No transport or ECU sensor decoding.
//! Nonnegative PCAPNG section lengths are enforced, which is stricter than the
//! legacy reference. Native resource caps fail instead of publishing a prefix.
use std::{fmt, sync::Arc};
pub const MAX_CAPTURE_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_CAPTURE_RECORD_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_CAPTURE_RECORDS: usize = 1_000_000;
pub const MAX_CAPTURE_SECTIONS: usize = 4096;
pub const MAX_CAPTURE_INTERFACES: usize = 16384;
pub const MAX_CAPTURE_OPTIONS: usize = 65536;
pub const TRANSPORT_MEANING: &str = "Original packet evidence at transport timestamps; no XCP DAQ, ECU acquisition time, sensor validity or tuning authority is established.";
#[derive(Debug, Clone)]
pub struct PcapError {
    code: &'static str,
    offset: Option<usize>,
    message: String,
}
impl PcapError {
    pub fn code(&self) -> &'static str {
        self.code
    }
    pub fn offset(&self) -> Option<usize> {
        self.offset
    }
}
impl fmt::Display for PcapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.code)?;
        if let Some(offset) = self.offset {
            write!(f, " at byte {offset}")?;
        }
        write!(f, ": {}", self.message)
    }
}
impl std::error::Error for PcapError {}
fn failure(code: &'static str, offset: Option<usize>, message: impl Into<String>) -> PcapError {
    PcapError {
        code,
        offset,
        message: message.into(),
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IncompleteTailPolicy {
    Reject,
    Retain,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureByteOrder {
    Little,
    Big,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureResolution {
    Decimal(u8),
    Binary(u8),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureTimestamp {
    pub ticks: u64,
    pub resolution: CaptureResolution,
    pub offset_seconds: i64,
}
impl CaptureResolution {
    pub fn denominator_decimal(&self) -> String {
        match *self {
            Self::Decimal(exponent) => format!("1{}", "0".repeat(usize::from(exponent))),
            Self::Binary(exponent) => {
                let mut value = "1".to_owned();
                for _ in 0..exponent {
                    value = decimal_multiply(&value, 2);
                }
                value
            }
        }
    }
}
impl CaptureTimestamp {
    /// Exact, possibly unreduced rational coordinate, even for10^127 clocks.
    pub fn fraction_parts(&self) -> (String, String) {
        let denominator = self.resolution.denominator_decimal();
        let product = decimal_multiply(&denominator, self.offset_seconds.unsigned_abs());
        let ticks = self.ticks.to_string();
        let numerator = if self.offset_seconds >= 0 {
            decimal_add(&product, &ticks, false)
        } else {
            match product
                .len()
                .cmp(&ticks.len())
                .then_with(|| product.cmp(&ticks))
            {
                std::cmp::Ordering::Equal => "0".into(),
                std::cmp::Ordering::Less => decimal_add(&ticks, &product, true),
                std::cmp::Ordering::Greater => format!("-{}", decimal_add(&product, &ticks, true)),
            }
        };
        (numerator, denominator)
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureNativeTimestamp {
    Classic { seconds: u32, fraction: u32 },
    PcapNg { ticks: u64, offset_seconds: i64 },
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturePacket {
    pub packet_index: usize,
    pub source_record_offset: usize,
    pub source_record_length: usize,
    pub payload_offset: usize,
    pub section_index: usize,
    pub interface_id: usize,
    pub link_type: u32,
    pub link_type_word: u32,
    pub captured_length: usize,
    pub original_length: u32,
    pub payload: Vec<u8>,
    pub timestamp: Option<CaptureTimestamp>,
    pub native_timestamp: Option<CaptureNativeTimestamp>,
    pub legacy_drop_count: Option<u16>,
    pub clock_id: String,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureFormat {
    Classic,
    PcapNg,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureOption {
    pub code: u16,
    pub value: Vec<u8>,
    pub source_offset: usize,
    pub padded_length: usize,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureSection {
    pub index: usize,
    pub byte_offset: usize,
    pub byte_order: CaptureByteOrder,
    pub version_major: u16,
    pub version_minor: u16,
    pub declared_length: Option<i64>,
    pub options: Vec<CaptureOption>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureInterface {
    pub section_index: usize,
    pub interface_id: usize,
    pub byte_offset: usize,
    pub link_type: u32,
    pub link_type_word: u32,
    pub snapshot_length: u32,
    pub reserved: u16,
    pub resolution: CaptureResolution,
    pub offset_seconds: i64,
    pub options: Vec<CaptureOption>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassicCaptureHeader {
    pub byte_order: CaptureByteOrder,
    pub version_major: u16,
    pub version_minor: u16,
    pub zone: i32,
    pub sigfigs: u32,
    pub snapshot_length: u32,
    pub link_type_word: u32,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureRecordKind {
    Packet,
    SectionHeader,
    Interface,
    Unsupported,
    IncompleteTail,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureRecord {
    pub kind: CaptureRecordKind,
    pub source_offset: usize,
    pub byte_length: usize,
    pub block_type: Option<u32>,
    pub section_index: Option<usize>,
    pub packet_index: Option<usize>,
    pub reason: Option<String>,
    pub raw: Vec<u8>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureSummary {
    pub format: CaptureFormat,
    pub complete_scan: bool,
    pub packet_count: usize,
    pub block_count: usize,
    pub section_count: usize,
    pub interface_count: usize,
    pub ignored_incomplete_tails: usize,
    pub unsupported_blocks: usize,
}
#[derive(Debug, Clone)]
struct PacketIndex {
    offset: u32,
    length: u32,
    payload: u32,
    captured: u32,
    original: u32,
    interface: u32,
    timestamp: Option<CaptureTimestamp>,
    native: Option<CaptureNativeTimestamp>,
    drops: Option<u16>,
}
#[derive(Debug, Clone)]
struct RecordIndex {
    offset: u32,
    length: u32,
    kind: CaptureRecordKind,
    block_type: Option<u32>,
    section: Option<u32>,
    packet: Option<u32>,
    reason: Option<&'static str>,
}
#[derive(Default)]
struct TailContext {
    section: Option<usize>,
    block_type: Option<u32>,
    declared_end: Option<usize>,
    expected_end: Option<usize>,
}
#[derive(Clone)]
pub struct PcapDocument {
    source: Arc<[u8]>,
    name: String,
    source_hash: String,
    classic: Option<ClassicCaptureHeader>,
    sections: Vec<CaptureSection>,
    interfaces: Vec<CaptureInterface>,
    packets: Vec<PacketIndex>,
    records: Vec<RecordIndex>,
    summary: CaptureSummary,
}
impl fmt::Debug for PcapDocument {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PcapDocument")
            .field("name", &self.name)
            .field("source_bytes", &self.source.len())
            .field("source_hash", &self.source_hash)
            .field("summary", &self.summary)
            .finish_non_exhaustive()
    }
}
impl PcapDocument {
    pub fn from_bytes_with(
        source: &[u8],
        name: impl Into<String>,
        policy: IncompleteTailPolicy,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, PcapError> {
        cancel(cancelled)?;
        let name = name.into();
        if source.len() > MAX_CAPTURE_BYTES || name.len() > 65536 {
            return Err(failure(
                "CAPTURE_LIMIT",
                None,
                "Capture source or name exceeds its native bound",
            ));
        }
        let Some(magic) = source.get(..4) else {
            return Err(failure(
                "PCAP_HEADER_TRUNCATED",
                Some(0),
                "Capture header is incomplete",
            ));
        };
        let classic = match magic {
            [0xd4, 0xc3, 0xb2, 0xa1] => Some((CaptureByteOrder::Little, 6)),
            [0xa1, 0xb2, 0xc3, 0xd4] => Some((CaptureByteOrder::Big, 6)),
            [0x4d, 0x3c, 0xb2, 0xa1] => Some((CaptureByteOrder::Little, 9)),
            [0xa1, 0xb2, 0x3c, 0x4d] => Some((CaptureByteOrder::Big, 9)),
            _ => None,
        };
        let format = if classic.is_some() {
            CaptureFormat::Classic
        } else if magic == [0x0a, 0x0d, 0x0d, 0x0a] {
            CaptureFormat::PcapNg
        } else {
            return Err(failure(
                "CAPTURE_MAGIC_UNSUPPORTED",
                Some(0),
                "Not a supported PCAP or PCAPNG container",
            ));
        };
        let mut result = Self {
            source: source.into(),
            name,
            source_hash: crate::offline_file::hash(source),
            classic: None,
            sections: Vec::new(),
            interfaces: Vec::new(),
            packets: Vec::new(),
            records: Vec::new(),
            summary: CaptureSummary {
                format,
                complete_scan: true,
                packet_count: 0,
                block_count: 0,
                section_count: 0,
                interface_count: 0,
                ignored_incomplete_tails: 0,
                unsupported_blocks: 0,
            },
        };
        if let Some((order, exponent)) = classic {
            result.parse_classic(order, exponent, policy, cancelled)?;
        } else {
            result.parse_ng(policy, cancelled)?;
        }
        cancel(cancelled)?;
        result.summary.packet_count = result.packets.len();
        result.summary.section_count = result.sections.len();
        result.summary.interface_count = result.interfaces.len();
        Ok(result)
    }
    fn parse_classic(
        &mut self,
        order: CaptureByteOrder,
        exponent: u8,
        policy: IncompleteTailPolicy,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(), PcapError> {
        if self.source.len() < 24 {
            return Err(failure(
                "PCAP_HEADER_TRUNCATED",
                Some(0),
                "PCAP global header is incomplete",
            ));
        }
        let major = half_at(&self.source, 4, order);
        let minor = half_at(&self.source, 6, order);
        if (major, minor) != (2, 4) {
            return Err(failure(
                "PCAP_VERSION",
                Some(4),
                "Only PCAP version2.4 is supported",
            ));
        }
        let snaplen = word_at(&self.source, 16, order);
        let link = word_at(&self.source, 20, order);
        self.classic = Some(ClassicCaptureHeader {
            byte_order: order,
            version_major: major,
            version_minor: minor,
            zone: word_at(&self.source, 8, order) as i32,
            sigfigs: word_at(&self.source, 12, order),
            snapshot_length: snaplen,
            link_type_word: link,
        });
        self.sections.push(CaptureSection {
            index: 0,
            byte_offset: 0,
            byte_order: order,
            version_major: major,
            version_minor: minor,
            declared_length: None,
            options: Vec::new(),
        });
        self.interfaces.push(CaptureInterface {
            section_index: 0,
            interface_id: 0,
            byte_offset: 0,
            link_type: link & 0xffff,
            link_type_word: link,
            snapshot_length: snaplen,
            reserved: 0,
            resolution: CaptureResolution::Decimal(exponent),
            offset_seconds: 0,
            options: Vec::new(),
        });
        let resolution = if exponent == 9 {
            1_000_000_000_u64
        } else {
            1_000_000
        };
        let mut at = 24;
        while at < self.source.len() {
            cancel(cancelled)?;
            if self.records.len() >= MAX_CAPTURE_RECORDS {
                return Err(failure(
                    "CAPTURE_RECORD_LIMIT",
                    Some(at),
                    "Capture exceeds one million records; no prefix was published",
                ));
            }
            if self.source.len() - at < 16 {
                return self.retain_tail(
                    at,
                    policy,
                    TailContext {
                        section: Some(0),
                        ..Default::default()
                    },
                    "Incomplete final PCAP packet header; confirmed EOF",
                );
            }
            let seconds = word_at(&self.source, at, order);
            let fraction = word_at(&self.source, at + 4, order);
            let captured = word_at(&self.source, at + 8, order);
            let original = word_at(&self.source, at + 12, order);
            if u64::from(fraction) >= resolution
                || captured > original
                || (snaplen != 0 && captured > snaplen)
            {
                return Err(failure(
                    "PCAP_PACKET_INVALID",
                    Some(at),
                    "Invalid PCAP packet lengths or timestamp fraction",
                ));
            }
            if captured as usize > MAX_CAPTURE_RECORD_BYTES {
                return Err(failure(
                    "PCAP_RECORD_LIMIT",
                    Some(at),
                    "A PCAP packet exceeds16MiB",
                ));
            }
            let length = 16 + captured as usize;
            if self.source.len() - at < length {
                return self.retain_tail(
                    at,
                    policy,
                    TailContext {
                        section: Some(0),
                        ..Default::default()
                    },
                    "Incomplete final PCAP packet payload; confirmed EOF",
                );
            }
            let packet = self.packets.len() as u32;
            self.packets.push(PacketIndex {
                offset: at as u32,
                length: length as u32,
                payload: (at + 16) as u32,
                captured,
                original,
                interface: 0,
                timestamp: Some(CaptureTimestamp {
                    ticks: u64::from(seconds) * resolution + u64::from(fraction),
                    resolution: CaptureResolution::Decimal(exponent),
                    offset_seconds: 0,
                }),
                native: Some(CaptureNativeTimestamp::Classic { seconds, fraction }),
                drops: None,
            });
            self.records.push(RecordIndex {
                offset: at as u32,
                length: length as u32,
                kind: CaptureRecordKind::Packet,
                block_type: None,
                section: Some(0),
                packet: Some(packet),
                reason: None,
            });
            self.summary.block_count += 1;
            at += length;
        }
        Ok(())
    }
    fn parse_ng(
        &mut self,
        policy: IncompleteTailPolicy,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(), PcapError> {
        let mut at = 0;
        let mut order = None;
        let mut section = None;
        let mut interfaces = Vec::new();
        let mut declared_end = None;
        let mut retained_options = 0;
        while at < self.source.len() {
            cancel(cancelled)?;
            if self.records.len() >= MAX_CAPTURE_RECORDS {
                return Err(failure(
                    "CAPTURE_RECORD_LIMIT",
                    Some(at),
                    "Capture exceeds one million records; no prefix was published",
                ));
            }
            if self.source.len() - at < 8 {
                if section.is_none() {
                    return Err(failure(
                        "PCAP_HEADER_TRUNCATED",
                        Some(at),
                        "First PCAPNG section is incomplete",
                    ));
                }
                return self.retain_tail(
                    at,
                    policy,
                    TailContext {
                        section: None,
                        declared_end: if declared_end == Some(at) {
                            None
                        } else {
                            declared_end
                        },
                        ..Default::default()
                    },
                    "Incomplete final PCAPNG block header; confirmed EOF",
                );
            }
            let is_section = self.source[at..at + 4] == [0x0a, 0x0d, 0x0d, 0x0a];
            if let Some(end) = declared_end
                && (at > end || (is_section && at != end) || (!is_section && at == end))
            {
                return Err(failure(
                    "PCAPNG_SECTION_LENGTH",
                    Some(at),
                    "Block boundary differs from the declared section length",
                ));
            }
            if is_section {
                if self.source.len() - at < 12 {
                    if section.is_none() {
                        return Err(failure(
                            "PCAP_HEADER_TRUNCATED",
                            Some(at),
                            "First PCAPNG section is incomplete",
                        ));
                    }
                    return self.retain_tail(
                        at,
                        policy,
                        TailContext {
                            block_type: Some(0x0a0d0d0a),
                            ..Default::default()
                        },
                        "Incomplete final PCAPNG section header; confirmed EOF",
                    );
                }
                order = Some(match &self.source[at + 8..at + 12] {
                    [0x4d, 0x3c, 0x2b, 0x1a] => CaptureByteOrder::Little,
                    [0x1a, 0x2b, 0x3c, 0x4d] => CaptureByteOrder::Big,
                    _ => {
                        return Err(failure(
                            "PCAPNG_ENDIAN_INVALID",
                            Some(at + 8),
                            "Invalid PCAPNG byte-order magic",
                        ));
                    }
                });
            }
            let order = order.ok_or_else(|| {
                failure(
                    "PCAPNG_SECTION_REQUIRED",
                    Some(at),
                    "PCAPNG block has no section context",
                )
            })?;
            let kind = word_at(&self.source, at, order);
            let length = word_at(&self.source, at + 4, order) as usize;
            if length < if is_section { 16 } else { 12 }
                || !length.is_multiple_of(4)
                || length > MAX_CAPTURE_RECORD_BYTES
            {
                return Err(failure(
                    "PCAPNG_BLOCK_INVALID",
                    Some(at),
                    "Invalid or over-limit PCAPNG block size",
                ));
            }
            let end = at + length;
            if !is_section && declared_end.is_some_and(|limit| end > limit) {
                return Err(failure(
                    "PCAPNG_SECTION_LENGTH",
                    Some(at),
                    "PCAPNG block exceeds its declared section boundary",
                ));
            }
            if end > self.source.len() {
                if section.is_none() {
                    return Err(failure(
                        "PCAP_HEADER_TRUNCATED",
                        Some(at),
                        "First PCAPNG section is incomplete",
                    ));
                }
                return self.retain_tail(
                    at,
                    policy,
                    TailContext {
                        section: if is_section { None } else { section },
                        block_type: Some(kind),
                        declared_end: if is_section { None } else { declared_end },
                        expected_end: Some(end),
                    },
                    "Incomplete final PCAPNG block; confirmed EOF",
                );
            }
            if word_at(&self.source, end - 4, order) as usize != length {
                return Err(failure(
                    "PCAPNG_LENGTH_MISMATCH",
                    Some(at),
                    "PCAPNG leading and trailing block lengths disagree",
                ));
            }
            let body = &self.source[at + 8..end - 4];
            let mut record = RecordIndex {
                offset: at as u32,
                length: length as u32,
                kind: CaptureRecordKind::Unsupported,
                block_type: Some(kind),
                section: section.map(|s: usize| s as u32),
                packet: None,
                reason: None,
            };
            match kind {
                0x0a0d0d0a => {
                    if body.len() < 16
                        || (half_at(body, 4, order), half_at(body, 6, order)) != (1, 0)
                    {
                        return Err(failure(
                            "PCAPNG_VERSION",
                            Some(at),
                            "Unsupported PCAPNG section header",
                        ));
                    }
                    if self.sections.len() >= MAX_CAPTURE_SECTIONS {
                        return Err(failure(
                            "PCAPNG_SECTION_LIMIT",
                            Some(at),
                            "Capture exceeds4096 sections",
                        ));
                    }
                    let declared = double_at(body, 8, order) as i64;
                    if declared < -1 {
                        return Err(failure(
                            "PCAPNG_SECTION_LENGTH",
                            Some(at),
                            "Section length must be-1 or nonnegative",
                        ));
                    }
                    declared_end = if declared < 0 {
                        None
                    } else {
                        Some(
                            usize::try_from(declared)
                                .ok()
                                .and_then(|n| end.checked_add(n))
                                .ok_or_else(|| {
                                    failure(
                                        "PCAPNG_SECTION_LENGTH",
                                        Some(at),
                                        "Declared section boundary overflows",
                                    )
                                })?,
                        )
                    };
                    let options = options(body, 16, order, at + 8, cancelled)?;
                    retained_options += options.len();
                    if retained_options > MAX_CAPTURE_OPTIONS {
                        return Err(failure(
                            "PCAPNG_OPTION_LIMIT",
                            Some(at),
                            "Capture exceeds65536 retained metadata options",
                        ));
                    }
                    let index = self.sections.len();
                    self.sections.push(CaptureSection {
                        index,
                        byte_offset: at,
                        byte_order: order,
                        version_major: 1,
                        version_minor: 0,
                        declared_length: Some(declared),
                        options,
                    });
                    section = Some(index);
                    interfaces.clear();
                    record.section = Some(index as u32);
                    record.kind = CaptureRecordKind::SectionHeader;
                }
                1 => {
                    if body.len() < 8 {
                        return Err(failure(
                            "PCAPNG_INTERFACE_INVALID",
                            Some(at),
                            "Incomplete PCAPNG interface definition",
                        ));
                    }
                    if self.interfaces.len() >= MAX_CAPTURE_INTERFACES {
                        return Err(failure(
                            "PCAPNG_INTERFACE_LIMIT",
                            Some(at),
                            "Capture exceeds16384 interfaces",
                        ));
                    }
                    let link = u32::from(half_at(body, 0, order));
                    let reserved = half_at(body, 2, order);
                    let snaplen = word_at(body, 4, order);
                    let options = options(body, 8, order, at + 8, cancelled)?;
                    retained_options += options.len();
                    if retained_options > MAX_CAPTURE_OPTIONS {
                        return Err(failure(
                            "PCAPNG_OPTION_LIMIT",
                            Some(at),
                            "Capture exceeds65536 retained metadata options",
                        ));
                    }
                    let mut resolution = CaptureResolution::Decimal(6);
                    let mut offset = 0;
                    for option in &options {
                        match option.code {
                            9 => {
                                if option.value.len() != 1 {
                                    return Err(failure(
                                        "PCAPNG_CLOCK_INVALID",
                                        Some(option.source_offset),
                                        "Timestamp resolution must be one byte",
                                    ));
                                }
                                let raw = option.value[0];
                                resolution = if raw & 128 != 0 {
                                    CaptureResolution::Binary(raw & 127)
                                } else {
                                    CaptureResolution::Decimal(raw)
                                };
                            }
                            14 => {
                                if option.value.len() != 8 {
                                    return Err(failure(
                                        "PCAPNG_CLOCK_INVALID",
                                        Some(option.source_offset),
                                        "Timestamp offset must be eight bytes",
                                    ));
                                }
                                offset = double_at(&option.value, 0, order) as i64;
                            }
                            _ => {}
                        }
                    }
                    let global = self.interfaces.len();
                    let id = interfaces.len();
                    self.interfaces.push(CaptureInterface {
                        section_index: section.unwrap(),
                        interface_id: id,
                        byte_offset: at,
                        link_type: link,
                        link_type_word: link,
                        snapshot_length: snaplen,
                        reserved,
                        resolution,
                        offset_seconds: offset,
                        options,
                    });
                    interfaces.push(global);
                    record.kind = CaptureRecordKind::Interface;
                }
                2 | 6 => {
                    if body.len() < 20 {
                        return Err(failure(
                            "PCAPNG_PACKET_INVALID",
                            Some(at),
                            "Incomplete PCAPNG packet header",
                        ));
                    }
                    let local = if kind == 2 {
                        usize::from(half_at(body, 0, order))
                    } else {
                        word_at(body, 0, order) as usize
                    };
                    let Some(&global) = interfaces.get(local) else {
                        return Err(failure(
                            "PCAPNG_PACKET_INVALID",
                            Some(at),
                            "PCAPNG packet references an undefined interface",
                        ));
                    };
                    let iface = &self.interfaces[global];
                    let high = word_at(body, 4, order);
                    let low = word_at(body, 8, order);
                    let captured = word_at(body, 12, order);
                    let original = word_at(body, 16, order);
                    if captured > original
                        || captured as usize > MAX_CAPTURE_RECORD_BYTES
                        || (iface.snapshot_length != 0 && captured > iface.snapshot_length)
                    {
                        return Err(failure(
                            "PCAPNG_PACKET_INVALID",
                            Some(at),
                            "Invalid PCAPNG captured, wire or snapshot length",
                        ));
                    }
                    let payload_end = 20 + ((captured as usize + 3) & !3);
                    if payload_end > body.len() {
                        return Err(failure(
                            "PCAPNG_PACKET_INVALID",
                            Some(at),
                            "PCAPNG payload padding exceeds its block",
                        ));
                    }
                    options(body, payload_end, order, at + 8, cancelled)?;
                    let ticks = (u64::from(high) << 32) | u64::from(low);
                    let index = self.packets.len();
                    self.packets.push(PacketIndex {
                        offset: at as u32,
                        length: length as u32,
                        payload: (at + 28) as u32,
                        captured,
                        original,
                        interface: global as u32,
                        timestamp: Some(CaptureTimestamp {
                            ticks,
                            resolution: iface.resolution,
                            offset_seconds: iface.offset_seconds,
                        }),
                        native: Some(CaptureNativeTimestamp::PcapNg {
                            ticks,
                            offset_seconds: iface.offset_seconds,
                        }),
                        drops: if kind == 2 {
                            Some(half_at(body, 2, order))
                        } else {
                            None
                        },
                    });
                    record.kind = CaptureRecordKind::Packet;
                    record.packet = Some(index as u32);
                }
                3 => {
                    if body.len() < 4 || interfaces.is_empty() {
                        return Err(failure(
                            "PCAPNG_PACKET_INVALID",
                            Some(at),
                            "Invalid PCAPNG simple packet context",
                        ));
                    }
                    let global = interfaces[0];
                    let iface = &self.interfaces[global];
                    let original = word_at(body, 0, order);
                    let captured = if iface.snapshot_length == 0 {
                        original
                    } else {
                        original.min(iface.snapshot_length)
                    };
                    if captured as usize > MAX_CAPTURE_RECORD_BYTES
                        || body.len() != 4 + ((captured as usize + 3) & !3)
                    {
                        return Err(failure(
                            "PCAPNG_PACKET_INVALID",
                            Some(at),
                            "Invalid PCAPNG simple-packet length or padding",
                        ));
                    }
                    let index = self.packets.len();
                    self.packets.push(PacketIndex {
                        offset: at as u32,
                        length: length as u32,
                        payload: (at + 12) as u32,
                        captured,
                        original,
                        interface: global as u32,
                        timestamp: None,
                        native: None,
                        drops: None,
                    });
                    record.kind = CaptureRecordKind::Packet;
                    record.packet = Some(index as u32);
                }
                _ => {
                    record.reason = Some("PCAPNG block retained without interpretation");
                    self.summary.unsupported_blocks += 1;
                }
            }
            self.records.push(record);
            self.summary.block_count += 1;
            at = end;
        }
        if declared_end.is_some_and(|end| end != self.source.len()) {
            return Err(failure(
                "PCAPNG_SECTION_LENGTH",
                Some(at),
                "Source EOF differs from the declared section boundary",
            ));
        }
        Ok(())
    }
    fn retain_tail(
        &mut self,
        at: usize,
        policy: IncompleteTailPolicy,
        context: TailContext,
        reason: &'static str,
    ) -> Result<(), PcapError> {
        if policy == IncompleteTailPolicy::Reject {
            return Err(failure("TRUNCATED_CAPTURE", Some(at), reason));
        }
        if context
            .declared_end
            .is_some_and(|end| context.expected_end != Some(end))
        {
            return Err(failure(
                "PCAPNG_SECTION_LENGTH",
                Some(at),
                "Incomplete final record does not exactly explain the declared section boundary",
            ));
        }
        self.records.push(RecordIndex {
            offset: at as u32,
            length: (self.source.len() - at) as u32,
            kind: CaptureRecordKind::IncompleteTail,
            block_type: context.block_type,
            section: context.section.map(|s| s as u32),
            packet: None,
            reason: Some(reason),
        });
        self.summary.ignored_incomplete_tails += 1;
        Ok(())
    }
    pub fn source_bytes(&self) -> &[u8] {
        &self.source
    }
    pub fn source_hash(&self) -> &str {
        &self.source_hash
    }
    pub fn source_name(&self) -> &str {
        &self.name
    }
    pub fn record_count(&self) -> usize {
        self.records.len()
    }
    pub fn packet(&self, index: usize) -> Option<CapturePacket> {
        let entry = self.packets.get(index)?;
        let interface = &self.interfaces[entry.interface as usize];
        Some(CapturePacket {
            packet_index: index,
            source_record_offset: entry.offset as usize,
            source_record_length: entry.length as usize,
            payload_offset: entry.payload as usize,
            section_index: interface.section_index,
            interface_id: interface.interface_id,
            link_type: interface.link_type,
            link_type_word: interface.link_type_word,
            captured_length: entry.captured as usize,
            original_length: entry.original,
            payload: self.source[entry.payload as usize..(entry.payload + entry.captured) as usize]
                .to_vec(),
            timestamp: entry.timestamp.clone(),
            native_timestamp: entry.native.clone(),
            legacy_drop_count: entry.drops,
            clock_id: if self.summary.format == CaptureFormat::Classic {
                "pcap:interface:0".into()
            } else {
                format!(
                    "pcapng:section:{}:interface:{}",
                    interface.section_index, interface.interface_id
                )
            },
        })
    }
    pub fn record(&self, index: usize) -> Option<CaptureRecord> {
        let record = self.records.get(index)?;
        Some(CaptureRecord {
            kind: record.kind,
            source_offset: record.offset as usize,
            byte_length: record.length as usize,
            block_type: record.block_type,
            section_index: record.section.map(|i| i as usize),
            packet_index: record.packet.map(|i| i as usize),
            reason: record.reason.map(str::to_owned),
            raw: self.source[record.offset as usize..(record.offset + record.length) as usize]
                .to_vec(),
        })
    }
    pub fn summary(&self) -> &CaptureSummary {
        &self.summary
    }
    pub fn classic_header(&self) -> Option<&ClassicCaptureHeader> {
        self.classic.as_ref()
    }
    pub fn sections(&self) -> &[CaptureSection] {
        &self.sections
    }
    pub fn interfaces(&self) -> &[CaptureInterface] {
        &self.interfaces
    }
}
fn cancel(cancelled: &dyn Fn() -> bool) -> Result<(), PcapError> {
    if cancelled() {
        Err(failure(
            "IMPORT_CANCELLED",
            None,
            "Capture inspection cancelled; no partial document was published",
        ))
    } else {
        Ok(())
    }
}
fn half_at(source: &[u8], at: usize, order: CaptureByteOrder) -> u16 {
    let bytes = source[at..at + 2].try_into().unwrap();
    match order {
        CaptureByteOrder::Little => u16::from_le_bytes(bytes),
        CaptureByteOrder::Big => u16::from_be_bytes(bytes),
    }
}
fn word_at(source: &[u8], at: usize, order: CaptureByteOrder) -> u32 {
    let bytes = source[at..at + 4].try_into().unwrap();
    match order {
        CaptureByteOrder::Little => u32::from_le_bytes(bytes),
        CaptureByteOrder::Big => u32::from_be_bytes(bytes),
    }
}
fn double_at(source: &[u8], at: usize, order: CaptureByteOrder) -> u64 {
    let bytes = source[at..at + 8].try_into().unwrap();
    match order {
        CaptureByteOrder::Little => u64::from_le_bytes(bytes),
        CaptureByteOrder::Big => u64::from_be_bytes(bytes),
    }
}
fn options(
    body: &[u8],
    mut at: usize,
    order: CaptureByteOrder,
    origin: usize,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<CaptureOption>, PcapError> {
    let mut result = Vec::new();
    let mut clock_codes = std::collections::HashSet::new();
    while at < body.len() {
        cancel(cancelled)?;
        if body.len() - at < 4 {
            return Err(failure(
                "PCAPNG_OPTION_INVALID",
                Some(origin + at),
                "Incomplete PCAPNG option header",
            ));
        }
        let code = half_at(body, at, order);
        let length = usize::from(half_at(body, at + 2, order));
        let offset = at;
        at += 4;
        let padded = (length + 3) & !3;
        if padded > body.len() - at {
            return Err(failure(
                "PCAPNG_OPTION_INVALID",
                Some(origin + offset),
                "PCAPNG option padding extends outside its block",
            ));
        }
        if code == 0 {
            if length != 0 || body[at..].iter().any(|&b| b != 0) {
                return Err(failure(
                    "PCAPNG_OPTION_INVALID",
                    Some(origin + offset),
                    "Invalid PCAPNG end-of-options padding",
                ));
            }
            break;
        }
        if result.len() >= MAX_CAPTURE_OPTIONS {
            return Err(failure(
                "PCAPNG_OPTION_LIMIT",
                Some(origin + offset),
                "PCAPNG block exceeds65536 options",
            ));
        }
        if matches!(code, 9 | 14) && !clock_codes.insert(code) {
            return Err(failure(
                "PCAPNG_CLOCK_INVALID",
                Some(origin + offset),
                "Duplicate PCAPNG clock option",
            ));
        }
        result.push(CaptureOption {
            code,
            value: body[at..at + length].to_vec(),
            source_offset: origin + offset,
            padded_length: 4 + padded,
        });
        at += padded;
    }
    Ok(result)
}
fn decimal_multiply(value: &str, factor: u64) -> String {
    if factor == 0 || value == "0" {
        return "0".into();
    }
    let mut digits = Vec::new();
    let mut carry = 0_u128;
    for byte in value.bytes().rev() {
        let product = u128::from(byte - b'0') * u128::from(factor) + carry;
        digits.push((product % 10) as u8 + b'0');
        carry = product / 10;
    }
    while carry != 0 {
        digits.push((carry % 10) as u8 + b'0');
        carry /= 10;
    }
    digits.reverse();
    String::from_utf8(digits).expect("decimal digits")
}
fn decimal_add(a: &str, b: &str, subtract: bool) -> String {
    let mut a = a.bytes().rev();
    let mut b = b.bytes().rev();
    let mut digits = Vec::new();
    let mut carry = 0_i16;
    loop {
        let x = a.next();
        let y = b.next();
        if x.is_none() && y.is_none() {
            break;
        }
        let x = i16::from(x.unwrap_or(b'0') - b'0');
        let y = i16::from(y.unwrap_or(b'0') - b'0');
        let mut value = if subtract {
            x - y - carry
        } else {
            x + y + carry
        };
        if subtract {
            carry = i16::from(value < 0);
            if value < 0 {
                value += 10;
            }
        } else {
            carry = value / 10;
            value %= 10;
        }
        digits.push(value as u8 + b'0');
    }
    if !subtract && carry != 0 {
        digits.push(carry as u8 + b'0');
    }
    while digits.len() > 1 && digits.last() == Some(&b'0') {
        digits.pop();
    }
    digits.reverse();
    String::from_utf8(digits).expect("decimal digits")
}
#[cfg(test)]
mod tests {
    use super::*;
    fn word(out: &mut Vec<u8>, value: u32, big: bool) {
        out.extend(if big {
            value.to_be_bytes()
        } else {
            value.to_le_bytes()
        });
    }
    fn half(out: &mut Vec<u8>, value: u16, big: bool) {
        out.extend(if big {
            value.to_be_bytes()
        } else {
            value.to_le_bytes()
        });
    }
    fn classic(
        big: bool,
        nano: bool,
        seconds: u32,
        fraction: u32,
        payload: &[u8],
        wire: u32,
    ) -> Vec<u8> {
        let mut bytes = Vec::new();
        word(&mut bytes, if nano { 0xa1b23c4d } else { 0xa1b2c3d4 }, big);
        half(&mut bytes, 2, big);
        half(&mut bytes, 4, big);
        for value in [0, 0, 65535, 0x04000001] {
            word(&mut bytes, value, big);
        }
        for value in [seconds, fraction, payload.len() as u32, wire] {
            word(&mut bytes, value, big);
        }
        bytes.extend(payload);
        bytes
    }
    #[test]
    fn synthetic_classic_endians_and_micro_nano_clocks_retain_exact_source_parts() {
        for big in [false, true] {
            for nano in [false, true] {
                let bytes = classic(big, nano, u32::MAX, 123, b"SYNTHETIC", 12);
                let document = PcapDocument::from_bytes_with(
                    &bytes,
                    "SYNTHETIC.pcap",
                    IncompleteTailPolicy::Reject,
                    &|| false,
                )
                .unwrap();
                assert_eq!(document.source_bytes(), bytes);
                assert_eq!(document.source_hash(), crate::offline_file::hash(&bytes));
                let packet = document.packet(0).unwrap();
                assert_eq!(packet.payload, b"SYNTHETIC");
                assert_eq!(packet.source_record_offset, 24);
                assert_eq!(packet.payload_offset, 40);
                assert_eq!(packet.captured_length, 9);
                assert_eq!(packet.original_length, 12);
                assert_eq!(packet.link_type, 1);
                assert_eq!(packet.link_type_word, 0x04000001);
                assert_eq!(
                    packet.native_timestamp,
                    Some(CaptureNativeTimestamp::Classic {
                        seconds: u32::MAX,
                        fraction: 123
                    })
                );
                let timestamp = packet.timestamp.unwrap();
                assert_eq!(
                    timestamp.resolution,
                    CaptureResolution::Decimal(if nano { 9 } else { 6 })
                );
                assert_eq!(
                    timestamp.ticks,
                    u64::from(u32::MAX) * (if nano { 1_000_000_000 } else { 1_000_000 }) + 123
                );
                assert!(document.packet(1).is_none());
            }
        }
    }
    fn ng_block(kind: u32, body: &[u8], big: bool) -> Vec<u8> {
        let length = (body.len() + 12) as u32;
        assert!(length.is_multiple_of(4));
        let mut bytes = Vec::new();
        word(&mut bytes, kind, big);
        word(&mut bytes, length, big);
        bytes.extend(body);
        word(&mut bytes, length, big);
        bytes
    }
    fn ng_section(big: bool, resolution: u8, ticks: u64, offset: i64, legacy: bool) -> Vec<u8> {
        let mut section = Vec::new();
        word(&mut section, 0x1a2b3c4d, big);
        half(&mut section, 1, big);
        half(&mut section, 0, big);
        section.extend([255; 8]);
        let mut bytes = ng_block(0x0a0d0d0a, &section, big);
        let mut interface = Vec::new();
        half(&mut interface, 1, big);
        half(&mut interface, 0, big);
        word(&mut interface, 65535, big);
        half(&mut interface, 9, big);
        half(&mut interface, 1, big);
        interface.extend([resolution, 0, 0, 0]);
        half(&mut interface, 14, big);
        half(&mut interface, 8, big);
        interface.extend(if big {
            offset.to_be_bytes()
        } else {
            offset.to_le_bytes()
        });
        interface.extend([0; 4]);
        bytes.extend(ng_block(1, &interface, big));
        let mut packet = Vec::new();
        if legacy {
            half(&mut packet, 0, big);
            half(&mut packet, 7, big);
        } else {
            word(&mut packet, 0, big);
        }
        for value in [(ticks >> 32) as u32, ticks as u32, 3, 3] {
            word(&mut packet, value, big);
        }
        packet.extend(b"abc\0");
        bytes.extend(ng_block(if legacy { 2 } else { 6 }, &packet, big));
        bytes
    }
    #[test]
    fn synthetic_pcapng_sections_reset_interfaces_and_retain_epb_pb_spb_and_unknown_blocks() {
        let mut bytes = ng_section(false, 0x82, 3, -1, false);
        bytes.extend(ng_block(0x00000bad, b"raw!", false));
        bytes.extend(ng_section(true, 9, 1, 2, true));
        let mut simple = Vec::new();
        word(&mut simple, 3, true);
        simple.extend(b"xyz\0");
        bytes.extend(ng_block(3, &simple, true));
        let document = PcapDocument::from_bytes_with(
            &bytes,
            "SYNTHETIC.pcapng",
            IncompleteTailPolicy::Reject,
            &|| false,
        )
        .unwrap();
        assert_eq!(document.summary().packet_count, 3);
        assert_eq!(document.summary().section_count, 2);
        assert_eq!(document.summary().unsupported_blocks, 1);
        let first = document.packet(0).unwrap();
        assert_eq!(first.section_index, 0);
        assert_eq!(first.interface_id, 0);
        assert_eq!(
            first.timestamp,
            Some(CaptureTimestamp {
                ticks: 3,
                resolution: CaptureResolution::Binary(2),
                offset_seconds: -1
            })
        );
        let second = document.packet(1).unwrap();
        assert_eq!(second.section_index, 1);
        assert_eq!(second.interface_id, 0);
        assert_eq!(second.legacy_drop_count, Some(7));
        assert_eq!(
            second.timestamp,
            Some(CaptureTimestamp {
                ticks: 1,
                resolution: CaptureResolution::Decimal(9),
                offset_seconds: 2
            })
        );
        let simple = document.packet(2).unwrap();
        assert_eq!(simple.payload, b"xyz");
        assert_eq!(simple.timestamp, None);
        assert_eq!(simple.native_timestamp, None);
        let unknown = document.record(3).unwrap();
        assert_eq!(unknown.kind, CaptureRecordKind::Unsupported);
        assert_eq!(unknown.block_type, Some(0xbad));
        assert!(unknown.reason.is_some());
        assert!(unknown.raw.ends_with(&16_u32.to_le_bytes()));
        assert_eq!(document.source_bytes(), bytes);
        assert_eq!(document.interfaces()[1].section_index, 1);
        assert_eq!(document.interfaces()[1].interface_id, 0);
    }
    #[test]
    fn exact_binary_decimal_clocks_and_negative_offsets_never_round_or_overflow() {
        assert_eq!(
            CaptureTimestamp {
                ticks: 3,
                resolution: CaptureResolution::Binary(2),
                offset_seconds: -1
            }
            .fraction_parts(),
            ("-1".into(), "4".into())
        );
        assert_eq!(
            CaptureTimestamp {
                ticks: 1,
                resolution: CaptureResolution::Decimal(9),
                offset_seconds: 2
            }
            .fraction_parts(),
            ("2000000001".into(), "1000000000".into())
        );
        assert_eq!(
            CaptureTimestamp {
                ticks: u64::MAX,
                resolution: CaptureResolution::Binary(127),
                offset_seconds: 0
            }
            .fraction_parts(),
            (
                "18446744073709551615".into(),
                "170141183460469231731687303715884105728".into()
            )
        );
        assert_eq!(
            CaptureTimestamp {
                ticks: 1,
                resolution: CaptureResolution::Decimal(127),
                offset_seconds: -1
            }
            .fraction_parts(),
            (
                format!("-{}", "9".repeat(127)),
                format!("1{}", "0".repeat(127))
            )
        );
        assert_eq!(
            CaptureTimestamp {
                ticks: 0,
                resolution: CaptureResolution::Decimal(127),
                offset_seconds: i64::MIN
            }
            .fraction_parts(),
            (
                format!("-9223372036854775808{}", "0".repeat(127)),
                format!("1{}", "0".repeat(127))
            )
        );
        assert_eq!(
            CaptureTimestamp {
                ticks: 1,
                resolution: CaptureResolution::Decimal(0),
                offset_seconds: -1
            }
            .fraction_parts(),
            ("0".into(), "1".into())
        );
    }
    #[test]
    fn only_physical_incomplete_eof_records_can_be_retained_by_explicit_policy() {
        let good = classic(false, false, 1, 0, b"whole", 5);
        let second = classic(false, false, 2, 0, b"partial", 7);
        for tail in [&second[24..second.len() - 3], &[0, 0]] {
            let bytes = [good.as_slice(), tail].concat();
            let document = PcapDocument::from_bytes_with(
                &bytes,
                "SYNTHETIC.pcap",
                IncompleteTailPolicy::Retain,
                &|| false,
            )
            .unwrap();
            assert_eq!(document.summary().packet_count, 1);
            assert_eq!(document.summary().ignored_incomplete_tails, 1);
            let fragment = document.record(1).unwrap();
            assert_eq!(fragment.kind, CaptureRecordKind::IncompleteTail);
            assert_eq!(fragment.raw, tail);
            assert!(fragment.reason.unwrap().contains("confirmed EOF"));
            assert!(
                PcapDocument::from_bytes_with(
                    &bytes,
                    "SYNTHETIC.pcap",
                    IncompleteTailPolicy::Reject,
                    &|| false
                )
                .is_err()
            );
        }
        let good = ng_section(false, 6, 0, 0, false);
        let last = ng_block(6, &[0; 24], false);
        let bytes = [good.as_slice(), &last[..last.len() - 2]].concat();
        let document = PcapDocument::from_bytes_with(
            &bytes,
            "SYNTHETIC.pcapng",
            IncompleteTailPolicy::Retain,
            &|| false,
        )
        .unwrap();
        assert_eq!(document.summary().packet_count, 1);
        assert_eq!(document.record(3).unwrap().raw, &last[..last.len() - 2]);
        assert!(
            PcapDocument::from_bytes_with(
                &bytes,
                "SYNTHETIC.pcapng",
                IncompleteTailPolicy::Reject,
                &|| false
            )
            .is_err()
        );
        let mut corrupt = good.clone();
        let end = corrupt.len();
        corrupt[end - 1] ^= 1;
        assert_eq!(
            PcapDocument::from_bytes_with(
                &corrupt,
                "SYNTHETIC.pcapng",
                IncompleteTailPolicy::Retain,
                &|| false
            )
            .unwrap_err()
            .code(),
            "PCAPNG_LENGTH_MISMATCH"
        );
        for end in 4..28 {
            assert!(
                PcapDocument::from_bytes_with(
                    &good[..end],
                    "SYNTHETIC.pcapng",
                    IncompleteTailPolicy::Retain,
                    &|| false
                )
                .is_err()
            );
        }
    }
    #[test]
    fn cancellation_is_observed_inside_a_single_metadata_options_block() {
        let mut body = Vec::new();
        word(&mut body, 0x1a2b3c4d, false);
        half(&mut body, 1, false);
        half(&mut body, 0, false);
        body.extend([255; 8]);
        for _ in 0..100 {
            half(&mut body, 42, false);
            half(&mut body, 0, false);
        }
        let bytes = ng_block(0x0a0d0d0a, &body, false);
        let checks = std::cell::Cell::new(0);
        let cancelled = || {
            let next = checks.get() + 1;
            checks.set(next);
            next >= 4
        };
        assert_eq!(
            PcapDocument::from_bytes_with(
                &bytes,
                "SYNTHETIC.pcapng",
                IncompleteTailPolicy::Reject,
                &cancelled
            )
            .unwrap_err()
            .code(),
            "IMPORT_CANCELLED"
        );
        assert_eq!(checks.get(), 4);
    }
    #[test]
    fn metadata_option_cap_allows_the_exact_boundary_and_complete_end_marker() {
        for count in [MAX_CAPTURE_OPTIONS, MAX_CAPTURE_OPTIONS + 1] {
            let mut body = Vec::new();
            word(&mut body, 0x1a2b3c4d, false);
            half(&mut body, 1, false);
            half(&mut body, 0, false);
            body.extend([255; 8]);
            for _ in 0..count {
                half(&mut body, 42, false);
                half(&mut body, 0, false);
            }
            body.extend([0; 4]);
            let bytes = ng_block(0x0a0d0d0a, &body, false);
            let result = PcapDocument::from_bytes_with(
                &bytes,
                "SYNTHETIC.pcapng",
                IncompleteTailPolicy::Reject,
                &|| false,
            );
            if count == MAX_CAPTURE_OPTIONS {
                assert_eq!(
                    result
                        .expect("exact option cap with complete terminator")
                        .sections()[0]
                        .options
                        .len(),
                    count
                );
            } else {
                assert_eq!(
                    result.expect_err("must reject option overflow").code(),
                    "PCAPNG_OPTION_LIMIT"
                );
            }
        }
    }
    #[test]
    fn declared_section_lengths_are_enforced_and_ambiguous_short_sections_are_rejected() {
        let mut known = ng_section(false, 6, 0, 0, false);
        let length = known.len() - 28;
        known[16..24].copy_from_slice(&(length as i64).to_le_bytes());
        assert!(
            PcapDocument::from_bytes_with(
                &known,
                "SYNTHETIC.pcapng",
                IncompleteTailPolicy::Reject,
                &|| false
            )
            .is_ok()
        );
        let truncated = &known[..known.len() - 2];
        let partial = PcapDocument::from_bytes_with(
            truncated,
            "SYNTHETIC.pcapng",
            IncompleteTailPolicy::Retain,
            &|| false,
        )
        .unwrap();
        assert_eq!(partial.summary().ignored_incomplete_tails, 1);
        assert_eq!(partial.summary().packet_count, 0);
        for declared in [-2, (length as i64) - 4, (length as i64) + 4] {
            let mut invalid = known.clone();
            invalid[16..24].copy_from_slice(&declared.to_le_bytes());
            assert_eq!(
                PcapDocument::from_bytes_with(
                    &invalid,
                    "SYNTHETIC.pcapng",
                    IncompleteTailPolicy::Retain,
                    &|| false
                )
                .expect_err("must reject section boundary")
                .code(),
                "PCAPNG_SECTION_LENGTH"
            );
        }
        let mut ambiguous = known[..known.len() - 2].to_vec();
        ambiguous[16..24].copy_from_slice(&((length as i64) + 4).to_le_bytes());
        assert_eq!(
            PcapDocument::from_bytes_with(
                &ambiguous,
                "SYNTHETIC.pcapng",
                IncompleteTailPolicy::Retain,
                &|| false
            )
            .expect_err("missing bytes do not explain declared boundary")
            .code(),
            "PCAPNG_SECTION_LENGTH"
        );
        let next = [known.as_slice(), &[0x0a, 0x0d, 0x0d, 0x0a]].concat();
        let partial = PcapDocument::from_bytes_with(
            &next,
            "SYNTHETIC.pcapng",
            IncompleteTailPolicy::Retain,
            &|| false,
        )
        .unwrap();
        assert_eq!(
            partial.record(3).unwrap().section_index,
            None,
            "incomplete new section must not inherit prior section identity"
        );
    }
    #[test]
    fn complete_malformed_headers_options_interfaces_and_lengths_are_never_ignored_tails() {
        for nano in [false, true] {
            let mut invalid = classic(
                false,
                nano,
                1,
                if nano { 1_000_000_000 } else { 1_000_000 },
                b"abc",
                3,
            );
            assert_eq!(
                PcapDocument::from_bytes_with(
                    &invalid,
                    "SYNTHETIC.pcap",
                    IncompleteTailPolicy::Retain,
                    &|| false
                )
                .expect_err("invalid fraction")
                .code(),
                "PCAP_PACKET_INVALID"
            );
            invalid[28..32].copy_from_slice(&0_u32.to_le_bytes());
            invalid[36..40].copy_from_slice(&2_u32.to_le_bytes());
            assert_eq!(
                PcapDocument::from_bytes_with(
                    &invalid,
                    "SYNTHETIC.pcap",
                    IncompleteTailPolicy::Retain,
                    &|| false
                )
                .expect_err("captured greater than wire")
                .code(),
                "PCAP_PACKET_INVALID"
            );
        }
        let good = ng_section(false, 6, 0, 0, false);
        let mut invalid = good.clone();
        invalid[46..48].copy_from_slice(&2_u16.to_le_bytes());
        assert_eq!(
            PcapDocument::from_bytes_with(
                &invalid,
                "SYNTHETIC.pcapng",
                IncompleteTailPolicy::Retain,
                &|| false
            )
            .expect_err("invalid resolution option")
            .code(),
            "PCAPNG_CLOCK_INVALID"
        );
        let mut invalid = good.clone();
        invalid[80..84].copy_from_slice(&1_u32.to_le_bytes());
        assert_eq!(
            PcapDocument::from_bytes_with(
                &invalid,
                "SYNTHETIC.pcapng",
                IncompleteTailPolicy::Retain,
                &|| false
            )
            .expect_err("undefined interface")
            .code(),
            "PCAPNG_PACKET_INVALID"
        );
        let no_interface = [good.as_slice(), &good[..28], &good[72..]].concat();
        assert_eq!(
            PcapDocument::from_bytes_with(
                &no_interface,
                "SYNTHETIC.pcapng",
                IncompleteTailPolicy::Retain,
                &|| false
            )
            .expect_err("new section must reset interfaces")
            .code(),
            "PCAPNG_PACKET_INVALID"
        );
        let mut duplicated = good[36..68].to_vec();
        duplicated.splice(28..28, good[44..52].iter().copied());
        let invalid = [
            good[..28].to_vec(),
            ng_block(1, &duplicated, false),
            good[72..].to_vec(),
        ]
        .concat();
        assert_eq!(
            PcapDocument::from_bytes_with(
                &invalid,
                "SYNTHETIC.pcapng",
                IncompleteTailPolicy::Retain,
                &|| false
            )
            .expect_err("duplicate clock option")
            .code(),
            "PCAPNG_CLOCK_INVALID"
        );
        let mut invalid = good.clone();
        invalid[66..68].copy_from_slice(&1_u16.to_le_bytes());
        assert_eq!(
            PcapDocument::from_bytes_with(
                &invalid,
                "SYNTHETIC.pcapng",
                IncompleteTailPolicy::Retain,
                &|| false
            )
            .expect_err("invalid terminal padding")
            .code(),
            "PCAPNG_OPTION_INVALID"
        );
        let mut padded = good.clone();
        padded[49..52].copy_from_slice(&[0xaa, 0xbb, 0xcc]);
        padded[103] = 0xff;
        let document = PcapDocument::from_bytes_with(
            &padded,
            "SYNTHETIC.pcapng",
            IncompleteTailPolicy::Reject,
            &|| false,
        )
        .unwrap();
        assert_eq!(document.packet(0).unwrap().payload, b"abc");
        assert_eq!(document.source_bytes(), padded);
    }
    #[test]
    fn immutable_packet_sources_do_not_follow_caller_or_presentation_mutation() {
        let mut bytes = classic(false, false, 1, 0, b"abc", 3);
        let original = bytes.clone();
        let document = PcapDocument::from_bytes_with(
            &bytes,
            "SYNTHETIC.pcap",
            IncompleteTailPolicy::Reject,
            &|| false,
        )
        .unwrap();
        bytes.fill(0);
        let mut packet = document.packet(0).unwrap();
        packet.payload.fill(0);
        packet.timestamp = None;
        let mut interface = document.interfaces()[0].clone();
        interface.offset_seconds = 50;
        assert_eq!(document.source_bytes(), original);
        assert_eq!(document.source_hash(), crate::offline_file::hash(&original));
        assert_eq!(document.packet(0).unwrap().payload, b"abc");
        assert_ne!(
            document
                .packet(0)
                .unwrap()
                .timestamp
                .unwrap()
                .offset_seconds,
            interface.offset_seconds
        );
        assert!(document.record(document.record_count()).is_none());
        for big in [false, true] {
            for resolution in [0xff, 0x7f] {
                let bytes = ng_section(big, resolution, u64::MAX, i64::MIN, false);
                let source = PcapDocument::from_bytes_with(
                    &bytes,
                    "SYNTHETIC.pcapng",
                    IncompleteTailPolicy::Reject,
                    &|| false,
                )
                .unwrap();
                let time = source.packet(0).unwrap().timestamp.unwrap();
                assert_eq!(time.ticks, u64::MAX);
                assert_eq!(time.offset_seconds, i64::MIN);
                assert_eq!(
                    time.resolution,
                    if resolution == 0xff {
                        CaptureResolution::Binary(127)
                    } else {
                        CaptureResolution::Decimal(127)
                    }
                );
            }
        }
    }
    #[test]
    fn resource_limits_and_header_prefix_mutations_fail_without_panic_or_prefix_success() {
        let good = ng_section(false, 6, 0, 0, false);
        for end in 0..good.len() {
            let _ = PcapDocument::from_bytes_with(
                &good[..end],
                "SYNTHETIC.pcapng",
                IncompleteTailPolicy::Retain,
                &|| false,
            );
        }
        for at in 0..good.len() {
            for value in [0, 1, 255] {
                let mut invalid = good.clone();
                invalid[at] = value;
                let _ = PcapDocument::from_bytes_with(
                    &invalid,
                    "SYNTHETIC.pcapng",
                    IncompleteTailPolicy::Retain,
                    &|| false,
                );
            }
        }
        assert_eq!(
            PcapDocument::from_bytes_with(
                &good,
                "x".repeat(65537),
                IncompleteTailPolicy::Reject,
                &|| false
            )
            .expect_err("name bound")
            .code(),
            "CAPTURE_LIMIT"
        );
        let mut oversized = good[..28].to_vec();
        word(&mut oversized, 6, false);
        word(&mut oversized, (MAX_CAPTURE_RECORD_BYTES + 4) as u32, false);
        assert_eq!(
            PcapDocument::from_bytes_with(
                &oversized,
                "SYNTHETIC.pcapng",
                IncompleteTailPolicy::Retain,
                &|| false
            )
            .expect_err("block cap must precede tail policy")
            .code(),
            "PCAPNG_BLOCK_INVALID"
        );
        let mut records = good[..28].to_vec();
        let unknown = ng_block(0xbad, b"", false);
        for _ in 0..MAX_CAPTURE_RECORDS {
            records.extend_from_slice(&unknown);
        }
        assert_eq!(
            PcapDocument::from_bytes_with(
                &records,
                "SYNTHETIC.pcapng",
                IncompleteTailPolicy::Retain,
                &|| false
            )
            .expect_err("record cap must never truncate")
            .code(),
            "CAPTURE_RECORD_LIMIT"
        );
    }
}
