//! Immutable offline HALTECH1 inspection. Per-group millisecond clocks and raw
//! i32 samples remain evidence; no shared grid or tuning authority is inferred.

use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

pub const MAX_LOG_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_CHANNELS: usize = 4_096;
pub const MAX_SELECTED_CHANNELS: usize = 32;
pub const MAX_SELECTED_VALUES: usize = 2_000_000;
pub const MAX_SAMPLE_FRAMES: usize = 1_000_000;
pub const RELEVANT_CHANNEL_IDS: [u16; 12] = [
    384, 385, 224, 15985, 230, 8018, 9882, 132, 2714, 225, 228, 229,
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HlgHeader {
    pub recorded_at: String,
    pub source_type: u8,
    pub version_bytes: [u8; 4],
    pub log_number: Option<u32>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PressureReference {
    Gauge,
    Absolute,
    Unspecified,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HlgChannel {
    pub id: u16,
    pub group: u8,
    pub name: String,
    pub short_name: String,
    pub description: String,
    pub unit_id: u16,
    pub unit: String,
    pub type_name: String,
    pub scaled: bool,
    pub pressure_reference: PressureReference,
    pub precision_hint: i8,
    pub display_min_raw: i32,
    pub display_max_raw: i32,
    pub sample_count: usize,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HlgValue {
    pub numerator: i64,
    pub divisor: u32,
}
impl HlgValue {
    pub fn text(&self) -> String {
        let digits = match self.divisor {
            1 => return self.numerator.to_string(),
            10 => 1,
            1000 => 3,
            _ => return format!("{}/{}", self.numerator, self.divisor),
        };
        let sign = if self.numerator < 0 { "-" } else { "" };
        let magnitude = self.numerator.unsigned_abs();
        format!(
            "{sign}{}.{:0digits$}",
            magnitude / u64::from(self.divisor),
            magnitude % u64::from(self.divisor)
        )
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HlgObservation {
    pub tick_ms: u32,
    pub raw: i32,
    pub value: Option<HlgValue>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HlgSeries {
    pub channel: HlgChannel,
    pub observations: Vec<HlgObservation>,
}
#[derive(Debug, Clone)]
pub struct HlgDocument {
    source: Arc<[u8]>,
    source_name: String,
    source_hash: String,
    header: HlgHeader,
    channels: Vec<HlgChannel>,
    event_count: usize,
    frames: Vec<Frame>,
    slots: HashMap<u16, usize>,
    unique_ticks: usize,
    start_tick: u32,
    end_tick: u32,
    channel_lookup: HashMap<u16, usize>,
    group_frames: [Vec<u32>; 16],
}
#[derive(Debug, Clone)]
struct Frame {
    offset: u32,
    tick_ms: u32,
    group: u8,
}
impl HlgDocument {
    pub fn from_bytes(source: &[u8], name: impl Into<String>) -> Result<Self, String> {
        Self::from_bytes_with(source, name, &|| false)
    }
    pub fn from_bytes_with(
        source: &[u8],
        name: impl Into<String>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, String> {
        check_cancelled(cancelled)?;
        if source.is_empty() || source.len() > MAX_LOG_BYTES {
            return Err("Choose a Haltech log from 1 byte to 128 MiB.".into());
        }
        let name = name.into();
        if name.len() > 65_536 {
            return Err("Haltech source name exceeds its size bound.".into());
        }
        parse(Arc::from(source), name, cancelled)
    }
    pub fn source_bytes(&self) -> &[u8] {
        &self.source
    }
    pub fn source_name(&self) -> &str {
        &self.source_name
    }
    pub fn source_hash(&self) -> &str {
        &self.source_hash
    }
    pub fn header(&self) -> &HlgHeader {
        &self.header
    }
    pub fn channels(&self) -> &[HlgChannel] {
        &self.channels
    }
    pub fn event_count(&self) -> usize {
        self.event_count
    }
    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }
    /// Matches the legacy inventory's sample_count: distinct recorded ticks
    /// across all groups, without constructing shared measurement rows.
    pub fn unique_tick_count(&self) -> usize {
        self.unique_ticks
    }
    pub fn start_tick_ms(&self) -> u32 {
        self.start_tick
    }
    pub fn end_tick_ms(&self) -> u32 {
        self.end_tick
    }
    /// One recorded observation, without materializing a selected series.
    pub fn observation(&self, channel_id: u16, sample_index: usize) -> Option<HlgObservation> {
        let channel = self.channels.get(*self.channel_lookup.get(&channel_id)?)?;
        let frame = self.group_frames[usize::from(channel.group)].get(sample_index)?;
        self.observation_at(channel, self.frames.get(*frame as usize)?)
    }
    /// First/last recorded ticks in this channel's own sampling group.
    pub fn channel_bounds(&self, channel_id: u16) -> Option<(u32, u32)> {
        let channel = self.channels.get(*self.channel_lookup.get(&channel_id)?)?;
        let frames = &self.group_frames[usize::from(channel.group)];
        Some((
            self.frames[*frames.first()? as usize].tick_ms,
            self.frames[*frames.last()? as usize].tick_ms,
        ))
    }
    fn observation_at(&self, channel: &HlgChannel, frame: &Frame) -> Option<HlgObservation> {
        let at = (frame.offset as usize).checked_add(4 * self.slots.get(&channel.id)?)?;
        let raw = i32::from_be_bytes(self.source.get(at..at.checked_add(4)?)?.try_into().ok()?);
        Some(HlgObservation {
            tick_ms: frame.tick_ms,
            raw,
            value: physical(channel, raw),
        })
    }
    pub fn selected_series(&self, selected: &[u16]) -> Result<Vec<HlgSeries>, String> {
        self.selected_series_with(selected, &|| false)
    }
    pub fn selected_series_with(
        &self,
        selected: &[u16],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Vec<HlgSeries>, String> {
        check_cancelled(cancelled)?;
        let selected_set: HashSet<_> = selected.iter().copied().collect();
        if selected.len() > MAX_SELECTED_CHANNELS || selected_set.len() != selected.len() {
            return Err("Choose at most 32 distinct Haltech channel IDs.".into());
        }
        if selected.iter().any(|id| !self.slots.contains_key(id)) {
            return Err("One or more requested channels are absent from this Haltech log.".into());
        }
        let channels: Vec<_> = self
            .channels
            .iter()
            .filter(|channel| selected_set.contains(&channel.id))
            .collect();
        if channels
            .iter()
            .try_fold(0usize, |total, channel| {
                total.checked_add(channel.sample_count)
            })
            .is_none_or(|total| total > MAX_SELECTED_VALUES)
        {
            return Err(
                "Selected Haltech series exceed 2,000,000 values; select fewer channels.".into(),
            );
        }
        let mut result: Vec<_> = channels
            .iter()
            .map(|channel| HlgSeries {
                channel: (*channel).clone(),
                observations: Vec::with_capacity(channel.sample_count),
            })
            .collect();
        for frame in &self.frames {
            check_cancelled(cancelled)?;
            for series in result
                .iter_mut()
                .filter(|series| series.channel.group == frame.group)
            {
                let observation = self
                    .observation_at(&series.channel, frame)
                    .ok_or("Immutable Haltech observation index is inconsistent.")?;
                series.observations.push(observation);
            }
        }
        check_cancelled(cancelled)?;
        Ok(result)
    }
}

fn check_cancelled(cancelled: &dyn Fn() -> bool) -> Result<(), String> {
    if cancelled() {
        Err("Haltech log read cancelled; no document published.".into())
    } else {
        Ok(())
    }
}
fn word(bytes: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes(
        bytes[offset..offset + 2]
            .try_into()
            .expect("checked HLG region"),
    )
}
fn long(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes(
        bytes[offset..offset + 4]
            .try_into()
            .expect("checked HLG region"),
    )
}
fn header(payload: &[u8]) -> Result<HlgHeader, String> {
    if payload.len() != 68 || payload[..8] != *b"HALTECH1" {
        return Err("Unsupported Haltech log header; expected HALTECH1.".into());
    }
    let year = word(payload, 48);
    let month = payload[50];
    let day = payload[51];
    let hour = payload[44];
    let minute = payload[45];
    let second = payload[46];
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        _ => 0,
    };
    if year == 0 || year > 9999 || day == 0 || day > days || hour > 23 || minute > 59 || second > 59
    {
        return Err("Haltech log recording date is invalid.".into());
    }
    Ok(HlgHeader {
        recorded_at: format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}"),
        source_type: payload[60],
        version_bytes: payload[8..12].try_into().unwrap(),
        log_number: (payload[60] != 0).then(|| long(payload, 52)),
    })
}
fn unit(id: u16, unit: u16) -> (&'static str, &'static str, bool, PressureReference) {
    match unit {
        0 => ("raw", "Raw", false, PressureReference::Unspecified),
        1 => ("rpm", "EngineSpeed", true, PressureReference::Unspecified),
        2 => ("%", "Percentage", true, PressureReference::Unspecified),
        3 if id == 385 => ("kPa gauge", "Pressure", true, PressureReference::Gauge),
        3 => (
            "kPa absolute",
            "Pressure",
            true,
            PressureReference::Absolute,
        ),
        27 => ("kPa", "AbsPressure", true, PressureReference::Unspecified),
        5 => ("C", "Temperature", true, PressureReference::Unspecified),
        6 => ("lambda", "AFR", true, PressureReference::Unspecified),
        _ => ("raw", "", false, PressureReference::Unspecified),
    }
}
fn physical(channel: &HlgChannel, raw: i32) -> Option<HlgValue> {
    if channel.scaled && raw as u32 & 0xffff0000 == 0x80000000 {
        return None;
    }
    let (offset, divisor) = match channel.unit_id {
        2 => (0, 10),
        3 if channel.id == 385 => (-1013, 10),
        3 | 27 => (0, 10),
        5 => (-2731, 10),
        6 => (0, 1000),
        _ => (0, 1),
    };
    Some(HlgValue {
        numerator: i64::from(raw) + offset,
        divisor,
    })
}
fn catalogue(payload: &[u8], ids: &[u16], group: u8) -> Result<Vec<HlgChannel>, String> {
    let mut result = Vec::with_capacity(ids.len());
    let mut cursor = 0;
    for id in ids {
        if payload.len() - cursor < 11 {
            return Err("Haltech channel metadata is truncated.".into());
        }
        let unit_id = word(payload, cursor);
        let precision_hint = payload[cursor + 2] as i8;
        let low = long(payload, cursor + 3) as i32;
        let high = long(payload, cursor + 7) as i32;
        cursor += 11;
        let mut texts = Vec::with_capacity(3);
        for _ in 0..3 {
            let length = payload[cursor..]
                .iter()
                .position(|byte| *byte == 0)
                .ok_or("Haltech channel metadata text is incomplete.")?;
            if length > 16_384 {
                return Err("Haltech channel metadata text exceeds 16,384 bytes.".into());
            }
            texts.push(
                payload[cursor..cursor + length]
                    .iter()
                    .map(|byte| char::from(*byte))
                    .collect::<String>(),
            );
            cursor += length + 1;
        }
        let (physical_unit, type_name, scaled, pressure_reference) = unit(*id, unit_id);
        let name = if !texts[1].is_empty() {
            texts[1].clone()
        } else if !texts[0].is_empty() {
            texts[0].clone()
        } else {
            format!("Channel {id}")
        };
        result.push(HlgChannel {
            id: *id,
            group,
            name,
            short_name: texts[0].clone(),
            description: texts[2].clone(),
            unit_id,
            unit: physical_unit.into(),
            type_name: if type_name.is_empty() {
                format!("UnitType {unit_id}")
            } else {
                type_name.into()
            },
            scaled,
            pressure_reference,
            precision_hint,
            display_min_raw: low,
            display_max_raw: high,
            sample_count: 0,
        });
    }
    if cursor != payload.len() {
        return Err("Haltech channel metadata count does not match its channel list.".into());
    }
    Ok(result)
}
fn parse(
    source: Arc<[u8]>,
    name: String,
    cancelled: &dyn Fn() -> bool,
) -> Result<HlgDocument, String> {
    let mut groups: [Option<Vec<u16>>; 16] = std::array::from_fn(|_| None);
    let mut counts = [0usize; 16];
    let mut last_ticks = [None; 16];
    let mut metadata = HashMap::new();
    let mut order = Vec::new();
    let mut slots = HashMap::new();
    let mut header_data = None;
    let mut current_header = None;
    let mut frames = Vec::new();
    let mut group_frames: [Vec<u32>; 16] = std::array::from_fn(|_| Vec::new());
    let mut ticks = HashSet::new();
    let mut event_count = 0;
    let mut cursor = 0;
    while cursor < source.len() {
        check_cancelled(cancelled)?;
        if source[cursor] == 255 {
            cursor += 1;
            continue;
        }
        if source.len() - cursor < 5 {
            return Err("Haltech log packet header is truncated.".into());
        }
        let tag = source[cursor];
        let size = long(&source, cursor + 1) as usize;
        if size < 5 || size > source.len() - cursor {
            return Err("Haltech log packet length is invalid or truncated.".into());
        }
        let group = usize::from(tag >> 4);
        let kind = tag & 15;
        let payload = &source[cursor + 5..cursor + size];
        if tag == 1 {
            let parsed = header(payload)?;
            let identity = [&payload[..59], &payload[60..]].concat();
            if header_data.as_ref().is_some_and(|prior| *prior != identity) {
                return Err(
                    "Multiple recording identities are not supported in one Haltech log.".into(),
                );
            }
            header_data = Some(identity);
            current_header = Some(parsed);
        } else if current_header.is_none() {
            return Err("Haltech channel data appeared before its recording header.".into());
        } else if kind == 6 {
            if payload.is_empty()
                || !payload.len().is_multiple_of(2)
                || payload.len() / 2 > MAX_CHANNELS
            {
                return Err("Haltech channel list is invalid.".into());
            }
            let ids: Vec<_> = payload
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_be_bytes(*pair))
                .collect();
            if ids.iter().copied().collect::<HashSet<_>>().len() != ids.len() {
                return Err("Haltech channel list contains duplicate IDs.".into());
            }
            if let Some(prior) = &groups[group] {
                if *prior != ids {
                    return Err("Haltech channel layout changed during the recording.".into());
                }
            } else {
                if order.len() + ids.len() > MAX_CHANNELS
                    || ids.iter().any(|id| slots.contains_key(id))
                {
                    return Err(
                        "Haltech channel IDs are duplicated between groups or too numerous.".into(),
                    );
                }
                for (index, id) in ids.iter().enumerate() {
                    slots.insert(*id, index);
                }
                order.extend_from_slice(&ids);
                groups[group] = Some(ids);
            }
        } else if kind == 9 {
            let ids = groups[group]
                .as_ref()
                .ok_or("Haltech metadata appeared before its channel list.")?;
            for channel in catalogue(payload, ids, group as u8)? {
                if metadata
                    .get(&channel.id)
                    .is_some_and(|prior| *prior != channel)
                {
                    return Err("Haltech channel metadata changed during the recording.".into());
                }
                metadata.insert(channel.id, channel);
            }
        } else if kind == 7 {
            let ids = groups[group]
                .as_ref()
                .ok_or("Haltech samples appeared before their channel list.")?;
            if ids.iter().any(|id| !metadata.contains_key(id)) {
                return Err(
                    "Haltech samples appeared before their complete channel metadata.".into(),
                );
            }
            if payload.len() != 4 + 4 * ids.len() {
                return Err("Haltech sample count does not match its channel list.".into());
            }
            if frames.len() >= MAX_SAMPLE_FRAMES {
                return Err("Haltech recording contains too many sample frames.".into());
            }
            let tick = long(payload, 0);
            if last_ticks[group].is_some_and(|prior| tick <= prior) {
                return Err("Haltech sample timestamps are repeated or run backwards.".into());
            }
            last_ticks[group] = Some(tick);
            ticks.insert(tick);
            counts[group] += 1;
            group_frames[group].push(frames.len() as u32);
            frames.push(Frame {
                offset: (cursor + 9) as u32,
                tick_ms: tick,
                group: group as u8,
            });
        } else if tag == 10 {
            event_count += 1;
        } else {
            return Err(format!("Unsupported Haltech log packet type {tag}."));
        }
        cursor += size;
    }
    if current_header.is_none()
        || metadata.is_empty()
        || ticks.is_empty()
        || order.iter().any(|id| !metadata.contains_key(id))
    {
        return Err("Haltech log is missing its catalogue or sample data.".into());
    }
    let channels: Vec<_> = order
        .into_iter()
        .map(|id| {
            let mut channel = metadata.remove(&id).expect("validated HLG catalogue");
            channel.sample_count = counts[usize::from(channel.group)];
            channel
        })
        .collect();
    let channel_lookup = channels
        .iter()
        .enumerate()
        .map(|(index, channel)| (channel.id, index))
        .collect();
    let start_tick = *ticks.iter().min().unwrap();
    let end_tick = *ticks.iter().max().unwrap();
    let mut hash = Sha256::new();
    for chunk in source.chunks(64 * 1024) {
        check_cancelled(cancelled)?;
        hash.update(chunk);
    }
    let source_hash = format!("{:x}", hash.finalize());
    check_cancelled(cancelled)?;
    Ok(HlgDocument {
        source,
        source_name: name,
        source_hash,
        header: current_header.unwrap(),
        channels,
        event_count,
        frames,
        slots,
        unique_ticks: ticks.len(),
        start_tick,
        end_tick,
        channel_lookup,
        group_frames,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn packet(tag: u8, payload: &[u8]) -> Vec<u8> {
        let mut data = vec![tag];
        data.extend_from_slice(&(payload.len() as u32 + 5).to_be_bytes());
        data.extend_from_slice(payload);
        data
    }
    fn synthetic() -> Vec<u8> {
        let mut header = vec![0; 68];
        header[..8].copy_from_slice(b"HALTECH1");
        header[48..50].copy_from_slice(&2024u16.to_be_bytes());
        header[50] = 7;
        header[51] = 3;
        let mut data = packet(1, &header);
        data.extend(packet(6, &384u16.to_be_bytes()));
        let mut metadata = Vec::new();
        metadata.extend_from_slice(&1u16.to_be_bytes());
        metadata.push(0);
        metadata.extend_from_slice(&0i32.to_be_bytes());
        metadata.extend_from_slice(&20000i32.to_be_bytes());
        metadata.extend_from_slice(b"RPM\0Engine Speed\0SYNTHETIC ONLY\0");
        data.extend(packet(9, &metadata));
        let mut sample = 1000u32.to_be_bytes().to_vec();
        sample.extend_from_slice(&2500i32.to_be_bytes());
        data.extend(packet(7, &sample));
        data
    }
    #[test]
    fn synthetic_complete_hlg_retains_raw_and_native_clock() {
        let bytes = synthetic();
        let doc = HlgDocument::from_bytes(&bytes, "SYNTHETIC.hlg").unwrap();
        assert_eq!(doc.source_bytes(), bytes);
        assert_eq!(doc.channels()[0].name, "Engine Speed");
        let series = doc.selected_series(&[384]).unwrap();
        assert_eq!(
            series[0].observations,
            [HlgObservation {
                tick_ms: 1000,
                raw: 2500,
                value: Some(HlgValue {
                    numerator: 2500,
                    divisor: 1
                })
            }]
        );
    }
    #[test]
    fn hlg_rejection_is_atomic_and_cancellable() {
        let mut bytes = synthetic();
        bytes.pop();
        assert!(HlgDocument::from_bytes(&bytes, "SYNTHETIC.hlg").is_err());
        assert!(HlgDocument::from_bytes_with(&synthetic(), "SYNTHETIC.hlg", &|| true).is_err());
    }

    fn group(data: &mut Vec<u8>, group: u8, channels: &[(u16, u16)]) {
        let ids: Vec<_> = channels
            .iter()
            .flat_map(|(id, _)| id.to_be_bytes())
            .collect();
        data.extend(packet(group << 4 | 6, &ids));
        let mut metadata = Vec::new();
        for (id, unit) in channels {
            metadata.extend_from_slice(&unit.to_be_bytes());
            metadata.push(255);
            metadata.extend_from_slice(&i32::MIN.to_be_bytes());
            metadata.extend_from_slice(&i32::MAX.to_be_bytes());
            metadata.extend_from_slice(format!("C{id}\0Channel {id}\0SYNTHETIC\0").as_bytes());
        }
        data.extend(packet(group << 4 | 9, &metadata));
    }
    fn frame(group: u8, tick: u32, values: &[i32]) -> Vec<u8> {
        let mut payload = tick.to_be_bytes().to_vec();
        for value in values {
            payload.extend_from_slice(&value.to_be_bytes());
        }
        packet(group << 4 | 7, &payload)
    }
    fn beginning() -> Vec<u8> {
        synthetic()[..73].to_vec()
    }

    #[test]
    fn units_pressure_references_and_reserved_missing_values_remain_explicit() {
        let fields = [
            (384, 1),
            (1400, 2),
            (385, 3),
            (224, 3),
            (900, 27),
            (229, 5),
            (230, 6),
            (999, 65535),
            (1000, 0),
        ];
        let mut data = beginning();
        group(&mut data, 0, &fields);
        data.extend(frame(
            0,
            1,
            &[1234, 125, 1013, 1013, 1500, 2731, 1000, i32::MIN, i32::MIN],
        ));
        data.extend(frame(0, 2, &[i32::MIN; 9]));
        data.extend(frame(0, 3, &[i32::MIN + 65536; 9]));
        let doc = HlgDocument::from_bytes(&data, "SYNTHETIC.hlg").unwrap();
        let selected: Vec<_> = fields.iter().map(|(id, _)| *id).collect();
        let series = doc.selected_series(&selected).unwrap();
        let values: Vec<_> = series
            .iter()
            .map(|item| item.observations[0].value.unwrap().text())
            .collect();
        assert_eq!(
            values,
            [
                "1234",
                "12.5",
                "0.0",
                "101.3",
                "150.0",
                "0.0",
                "1.000",
                "-2147483648",
                "-2147483648"
            ]
        );
        for item in &series[..7] {
            assert!(item.observations[1].value.is_none());
            assert!(item.observations[2].value.is_some());
            assert_eq!(item.observations[1].raw, i32::MIN);
        }
        for item in &series[7..] {
            assert!(item.observations[1].value.is_some());
        }
        assert_eq!(
            series[2].channel.pressure_reference,
            PressureReference::Gauge
        );
        assert_eq!(
            series[3].channel.pressure_reference,
            PressureReference::Absolute
        );
        assert_eq!(series[4].channel.unit, "kPa");
        assert!(!series[7].channel.scaled);
        assert_eq!(series[7].channel.type_name, "UnitType 65535");
    }
    #[test]
    fn separate_groups_keep_asynchronous_timestamps_and_do_not_form_fake_rows() {
        let mut data = beginning();
        group(&mut data, 0, &[(384, 1)]);
        group(&mut data, 1, &[(230, 6)]);
        data.extend(frame(0, 1000, &[1000]));
        data.push(255);
        data.extend(frame(1, 1050, &[1100]));
        data.extend(packet(10, b"opaque auxiliary event"));
        data.extend(frame(0, 1100, &[2000]));
        let doc = HlgDocument::from_bytes(&data, "SYNTHETIC.hlg").unwrap();
        assert_eq!(doc.frame_count(), 3);
        assert_eq!(doc.unique_tick_count(), 3);
        assert_eq!((doc.start_tick_ms(), doc.end_tick_ms()), (1000, 1100));
        assert_eq!(doc.event_count(), 1);
        let series = doc.selected_series(&[230, 384]).unwrap();
        assert_eq!(series[0].channel.id, 384);
        assert_eq!(
            series[0]
                .observations
                .iter()
                .map(|item| item.tick_ms)
                .collect::<Vec<_>>(),
            [1000, 1100]
        );
        assert_eq!(series[1].observations[0].tick_ms, 1050);
        assert_eq!(series[1].observations.len(), 1);
        let mut data = beginning();
        group(&mut data, 0, &[(384, 1)]);
        group(&mut data, 1, &[(230, 6)]);
        data.extend(frame(0, 1000, &[1000]));
        data.extend(frame(1, 1000, &[1000]));
        assert_eq!(
            HlgDocument::from_bytes(&data, "SYNTHETIC")
                .unwrap()
                .unique_tick_count(),
            1
        );
    }
    #[test]
    fn changing_or_ambiguous_catalogues_and_nonincreasing_group_ticks_fail() {
        let good = synthetic();
        for suffix in [
            frame(0, 1000, &[1]),
            frame(0, 999, &[1]),
            packet(0x16, &384u16.to_be_bytes()),
            packet(6, &385u16.to_be_bytes()),
            packet(6, &[1, 128, 1, 128]),
            packet(2, b"unknown"),
        ] {
            let mut bad = good.clone();
            bad.extend(suffix);
            assert!(HlgDocument::from_bytes(&bad, "SYNTHETIC").is_err());
        }
        let mut bad = beginning();
        bad.extend(frame(0, 0, &[1]));
        assert!(HlgDocument::from_bytes(&bad, "SYNTHETIC").is_err());
        let mut bad = beginning();
        bad.extend(packet(6, &384u16.to_be_bytes()));
        bad.extend(frame(0, 0, &[1]));
        assert!(HlgDocument::from_bytes(&bad, "SYNTHETIC").is_err());
        let mut bad = good;
        group(&mut bad, 0, &[(384, 6)]);
        assert!(HlgDocument::from_bytes(&bad, "SYNTHETIC").is_err());
    }
    #[test]
    fn repeated_headers_allow_only_the_documented_sequence_byte_to_vary() {
        let mut good = synthetic();
        let mut repeated = beginning();
        repeated[5 + 59] = 17;
        good.extend_from_slice(&repeated);
        assert!(HlgDocument::from_bytes(&good, "SYNTHETIC").is_ok());
        let mut bad = synthetic();
        repeated[5 + 58] = 17;
        bad.extend_from_slice(&repeated);
        assert!(HlgDocument::from_bytes(&bad, "SYNTHETIC").is_err());
        for (offset, value) in [(44, 24), (45, 60), (46, 60), (50, 13), (51, 0)] {
            let mut bad = synthetic();
            bad[5 + offset] = value;
            assert!(HlgDocument::from_bytes(&bad, "SYNTHETIC").is_err());
        }
        let mut bad = synthetic();
        bad[5 + 50] = 2;
        bad[5 + 51] = 30;
        assert!(HlgDocument::from_bytes(&bad, "SYNTHETIC").is_err());
    }
    #[test]
    fn latin1_catalogue_text_and_exact_selection_limits_are_preserved() {
        let mut data = beginning();
        data.extend(packet(6, &384u16.to_be_bytes()));
        let mut metadata = vec![0, 1, 0];
        metadata.extend_from_slice(&0i32.to_be_bytes());
        metadata.extend_from_slice(&10000i32.to_be_bytes());
        metadata.extend_from_slice(b"\0\xb0\0\0");
        data.extend(packet(9, &metadata));
        data.extend(frame(0, 0, &[1]));
        let doc = HlgDocument::from_bytes(&data, "SYNTHETIC").unwrap();
        assert_eq!(doc.channels()[0].name, "°");
        assert!(doc.selected_series(&[]).unwrap().is_empty());
        assert!(doc.selected_series(&[384, 384]).is_err());
        assert!(doc.selected_series(&[1]).is_err());
        assert!(doc.selected_series(&(0..33).collect::<Vec<_>>()).is_err());
        let mut data = beginning();
        let channels: Vec<_> = (0..32).map(|id| (id, 0)).collect();
        group(&mut data, 0, &channels);
        for tick in 0..62_501 {
            data.extend(frame(0, tick, &[0; 32]));
        }
        let doc = HlgDocument::from_bytes(&data, "SYNTHETIC bound").unwrap();
        assert!(
            doc.selected_series(&(0..32).collect::<Vec<_>>())
                .unwrap_err()
                .contains("2,000,000")
        );
    }
    #[test]
    fn every_truncated_prefix_is_checked_and_cancellation_survives_validation() {
        let data = synthetic();
        for end in 0..data.len() {
            assert!(HlgDocument::from_bytes(&data[..end], "SYNTHETIC").is_err());
        }
        let calls = std::cell::Cell::new(0);
        let cancelled = || {
            let count = calls.get();
            calls.set(count + 1);
            count >= 3
        };
        assert!(
            HlgDocument::from_bytes_with(&data, "SYNTHETIC", &cancelled)
                .unwrap_err()
                .contains("cancelled")
        );
        let doc = HlgDocument::from_bytes(&data, "SYNTHETIC").unwrap();
        assert!(doc.selected_series_with(&[384], &|| true).is_err());
        assert_eq!(doc.source_bytes(), data);
        assert_eq!(doc.source_hash(), format!("{:x}", Sha256::digest(&data)));
    }
    #[test]
    fn lazy_observations_and_bounds_use_each_channels_recorded_group_index() {
        let mut data = beginning();
        group(&mut data, 0, &[(384, 1), (385, 3)]);
        group(&mut data, 1, &[(230, 6)]);
        group(&mut data, 2, &[(999, 0)]);
        data.extend(frame(0, 1000, &[1000, 1013]));
        data.extend(frame(1, 1050, &[1100]));
        data.extend(frame(0, 1100, &[2000, i32::MIN]));
        let doc = HlgDocument::from_bytes(&data, "SYNTHETIC asynchronous").unwrap();
        assert_eq!(doc.channel_bounds(384), Some((1000, 1100)));
        assert_eq!(doc.channel_bounds(230), Some((1050, 1050)));
        assert_eq!(doc.channel_bounds(999), None);
        assert_eq!(doc.channel_bounds(8000), None);
        for series in doc.selected_series(&[384, 385, 230]).unwrap() {
            for (index, expected) in series.observations.iter().enumerate() {
                assert_eq!(
                    doc.observation(series.channel.id, index).as_ref(),
                    Some(expected)
                );
            }
            assert!(
                doc.observation(series.channel.id, series.observations.len())
                    .is_none()
            );
        }
        assert!(doc.observation(999, 0).is_none());
        assert!(doc.observation(8000, 0).is_none());
        assert!(doc.observation(384, usize::MAX).is_none());
        assert!(doc.observation(385, 1).unwrap().value.is_none());
    }
}
