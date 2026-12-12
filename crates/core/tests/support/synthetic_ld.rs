#![allow(dead_code)]
//! Invented little-endian test bytes assembled without a production LD writer.
pub struct ChannelSpec<'a> {
    pub name: &'a str,
    pub unit: &'a str,
    pub rate: u16,
    pub tag: u16,
    pub samples: Vec<u32>,
    pub markers: Vec<(u16, u32)>,
}
pub fn put16(bytes: &mut [u8], at: usize, value: u16) {
    bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
}
pub fn put32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}
pub fn get32(bytes: &[u8], at: usize) -> usize {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize
}
pub fn synthetic_ld() -> Vec<u8> {
    build(&[
        ChannelSpec {
            name: "Synthetic Engine Speed",
            unit: "rpm",
            rate: 10,
            tag: 7,
            samples: [0.0f32, 1500.0, 2000.0, 2500.0].map(f32::to_bits).to_vec(),
            markers: vec![(0, 0), (1, 1)],
        },
        ChannelSpec {
            name: "Synthetic Manifold Pressure",
            unit: "kPa",
            rate: 5,
            tag: 7,
            samples: [90.0f32, 95.0, 100.0].map(f32::to_bits).to_vec(),
            markers: vec![(0, 0), (1, 1)],
        },
    ])
}
pub fn build(channels: &[ChannelSpec<'_>]) -> Vec<u8> {
    assemble(channels, &[])
}
/// The same, with a table of named states before the channel list as an
/// M130's log has one, its place at 0x690, and the header's ECU, date,
/// time and comment filled in. A tag 3 channel at place `i` names
/// enumeration `500 + i`.
pub fn build_with_states(
    channels: &[ChannelSpec<'_>],
    states: &[(u16, &[(i16, &str)])],
) -> Vec<u8> {
    assemble(channels, &state_table(states))
}
pub fn state_table(states: &[(u16, &[(i16, &str)])]) -> Vec<u8> {
    fn record(table: &mut Vec<u8>, kind: u16, below: u16, payload: &[u8]) {
        table.extend(kind.to_le_bytes());
        table.extend(0u16.to_le_bytes());
        table.extend(below.to_le_bytes());
        table.extend((payload.len() as u16).to_le_bytes());
        table.extend(payload);
    }
    let mut table = Vec::new();
    table.extend(1u32.to_le_bytes());
    table.extend((states.len() as u32).to_le_bytes());
    for (number, values) in states {
        record(&mut table, 2, values.len() as u16, &number.to_le_bytes());
        for (place, (value, name)) in values.iter().enumerate() {
            let mut payload = value.to_le_bytes().to_vec();
            payload.extend(name.as_bytes());
            payload.push(0);
            // Every other value carries a record of its own, as a real
            // log's do.
            let extra = u16::from(place.is_multiple_of(2));
            record(&mut table, 3, extra, &payload);
            if extra == 1 {
                record(&mut table, 6, 0, &1u16.to_le_bytes());
            }
        }
    }
    table
}
fn assemble(channels: &[ChannelSpec<'_>], table: &[u8]) -> Vec<u8> {
    let first = 0x700 + table.len();
    let sizes: Vec<_> = channels
        .iter()
        .map(|c| {
            124 + 44
                + c.markers.len() * 6
                + 70
                + 8
                + 8
                + c.name.len()
                + 1
                + if c.tag == 3 { 10 } else { 0 }
        })
        .collect();
    let data_start = first + sizes.iter().sum::<usize>() + 124;
    let length = data_start
        + channels
            .iter()
            .map(|c| c.samples.len() * if c.tag == 3 { 2 } else { 4 })
            .sum::<usize>();
    let mut bytes = vec![0; length];
    put32(&mut bytes, 0, 0x40);
    put32(&mut bytes, 8, first as u32);
    put32(&mut bytes, 12, data_start as u32);
    put32(&mut bytes, 0x24, 0x6e2);
    bytes[0x4a..0x4c].copy_from_slice(b"M1");
    put16(&mut bytes, 0x56, channels.len() as u16 + 1);
    put16(&mut bytes, 0x58, channels.len() as u16 + 1);
    if !table.is_empty() {
        bytes[0x700..first].copy_from_slice(table);
        put32(&mut bytes, 0x690, 0x700);
        put32(&mut bytes, 0x46, 12345);
        bytes[0x5e..0x68].copy_from_slice(b"06/12/2026");
        bytes[0x7e..0x86].copy_from_slice(b"19:37:40");
        bytes[0x624..0x62b].copy_from_slice(b"coolant");
    }
    let (mut node, mut previous, mut data) = (first, 0, data_start);
    for (i, c) in channels.iter().enumerate() {
        let next = node + sizes[i];
        put32(&mut bytes, node, previous as u32);
        put32(&mut bytes, node + 4, next as u32);
        put32(&mut bytes, node + 8, data as u32);
        put32(&mut bytes, node + 12, c.samples.len() as u32);
        put16(&mut bytes, node + 16, 100 + i as u16);
        put16(&mut bytes, node + 18, c.tag);
        put16(&mut bytes, node + 20, if c.tag == 3 { 2 } else { 4 });
        put16(&mut bytes, node + 22, c.rate);
        put16(&mut bytes, node + 26, 1);
        put16(&mut bytes, node + 28, 1);
        let short = c.name.len().min(31);
        bytes[node + 32..node + 32 + short].copy_from_slice(&c.name.as_bytes()[..short]);
        bytes[node + 64..node + 64 + c.unit.len()].copy_from_slice(c.unit.as_bytes());
        let validity = node + 124;
        let properties = validity + 44 + c.markers.len() * 6;
        put32(&mut bytes, node + 0x74, validity as u32);
        put32(&mut bytes, node + 0x78, properties as u32);
        put16(&mut bytes, validity + 2, c.rate);
        put32(&mut bytes, validity + 4, c.markers.len() as u32);
        put32(&mut bytes, validity + 8, (validity + 44) as u32);
        for (j, &(state, index)) in c.markers.iter().enumerate() {
            put16(&mut bytes, validity + 44 + j * 6, state);
            put32(&mut bytes, validity + 46 + j * 6, index);
        }
        let list = properties + 70;
        put32(&mut bytes, properties + 2, list as u32);
        put32(&mut bytes, list, 1);
        put32(&mut bytes, list + 4, if c.tag == 3 { 2 } else { 1 });
        put16(&mut bytes, list + 8, 4);
        put16(&mut bytes, list + 14, c.name.len() as u16 + 1);
        bytes[list + 16..list + 16 + c.name.len()].copy_from_slice(c.name.as_bytes());
        if c.tag == 3 {
            let enum_at = list + 17 + c.name.len();
            put16(&mut bytes, enum_at, 5);
            put16(&mut bytes, enum_at + 6, 2);
            put16(&mut bytes, enum_at + 8, 500 + i as u16);
        }
        for &sample in &c.samples {
            let width = if c.tag == 3 { 2 } else { 4 };
            bytes[data..data + width].copy_from_slice(&sample.to_le_bytes()[..width]);
            data += width;
        }
        previous = node;
        node = next;
    }
    put32(&mut bytes, node, previous as u32);
    put32(&mut bytes, node + 8, length as u32);
    bytes
}
