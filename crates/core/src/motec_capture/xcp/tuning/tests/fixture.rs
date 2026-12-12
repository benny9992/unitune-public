//! Wholly synthetic literal datagrams. No sockets, ECU, vendor package or tune.
use super::*;
pub(super) const PATHS: [&str; 8] = [
    "Engine.Speed.Reference.Engine Speed",
    "Inlet.Manifold.Pressure.Value",
    "Exhaust.Lambda.Value",
    "Fuel.Mixture Aim.Value",
    "Fuel.Closed Loop.Control.Bank 1.Trim.Value",
    "Coolant.Temperature.Value",
    "Engine.Run Time.Value",
    "Engine.Overrun.State",
];
pub(super) fn catalog() -> XcpCatalog {
    let units = ["deg/s", "Pa", "LA", "LA", "ratio", "C", "s", ""];
    let declarations=PATHS.iter().enumerate().map(|(index,name)|format!("<Synthetic.Value Name=\"{name}\"><Properties><Value Type=\"{}\" Unit=\"{}\"{}><Address Base=\"1\" Offset=\"{}\"/></Value></Properties></Synthetic.Value>",if index==7{"enum"}else{"f32"},units[index],if index==7{" EnumID=\"7\""}else{""},1024+index*4)).collect::<String>();
    let definition = super::super::super::tests::definition().replacen(
        "<Items><Synthetic.Group",
        &format!("<Items>{declarations}<Synthetic.Group"),
        1,
    );
    super::super::super::tests::parse(&definition, &super::super::super::tests::a2l()).unwrap()
}
pub(super) fn datagram(body: &[u8], inbound: bool) -> Vec<u8> {
    let mut out = Vec::from(if inbound {
        [
            0, 0x11, 0x22, 0x33, 0x44, 0x55, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff,
        ]
    } else {
        [
            0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0, 0x11, 0x22, 0x33, 0x44, 0x55,
        ]
    });
    out.extend([8, 0, 0x45, 0]);
    out.extend(((20 + 8 + 4 + body.len()) as u16).to_be_bytes());
    out.extend([0, 0, 0, 0, 0x40, 0x11, 0, 0]);
    out.extend(if inbound {
        [10, 0, 0, 2, 10, 0, 0, 1]
    } else {
        [10, 0, 0, 1, 10, 0, 0, 2]
    });
    out.extend((if inbound { 5555u16 } else { 40000u16 }).to_be_bytes());
    out.extend((if inbound { 40000u16 } else { 5555u16 }).to_be_bytes());
    out.extend(((8 + 4 + body.len()) as u16).to_be_bytes());
    out.extend([0, 0]);
    out.extend((body.len() as u16).to_le_bytes());
    out.extend(1u16.to_be_bytes());
    out.extend(body);
    out
}
pub(super) fn dto() -> Vec<u8> {
    values([6000.0, 100000.0, 1.1, 1.0, 1.05, 80.0, 7.0])
}
pub(in crate::motec_capture::xcp::tuning) fn values(values: [f32; 7]) -> Vec<u8> {
    let mut body = vec![0, 3, 0, 2, 0, 0, 0, 1];
    for value in values {
        body.extend(value.to_bits().to_be_bytes());
    }
    body.extend(0u32.to_be_bytes());
    datagram(&body, true)
}
pub(super) fn setup() -> Vec<Vec<u8>> {
    vec![
        datagram(&[0xff, 0], false),
        datagram(&[0xe2, 0, 0, 2, 0, 0], false),
        datagram(&[0xe1, 0xff, 8, 1, 0, 0, 4, 0], false),
        datagram(&[0xe0, 0, 0, 2, 0, 1, 1, 0], false),
    ]
}
pub(super) fn setup_single(index: u32) -> Vec<Vec<u8>> {
    let mut address = vec![0xe1, 0xff, 1, 1];
    address.extend((1024 + index * 4).to_be_bytes());
    vec![
        datagram(&[0xff, 0], false),
        datagram(&[0xe2, 0, 0, 2, 0, 0], false),
        datagram(&address, false),
        datagram(&[0xe0, 0, 0, 2, 0, 1, 1, 0], false),
    ]
}
pub(super) fn single(index: u32, value: f32) -> Vec<u8> {
    // A separately observed one-entry ODT. Configuration changes affect only this packet.
    let mut body = vec![0, 3, 0, 2, 0, 0, 0, 1];
    body.extend(value.to_bits().to_be_bytes());
    let _ = index;
    datagram(&body, true)
}
pub(in crate::motec_capture::xcp::tuning) fn capture(records: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut packets = vec![
        (0, datagram(&[0xff, 0], false)),
        (0, datagram(&[0xe2, 0, 0, 2, 0, 0], false)),
        (0, datagram(&[0xe1, 0xff, 8, 1, 0, 0, 4, 0], false)),
        (0, datagram(&[0xe0, 0, 0, 2, 0, 1, 1, 0], false)),
    ];
    packets.extend_from_slice(records);
    let mut bytes = vec![0xd4, 0xc3, 0xb2, 0xa1, 2, 0, 4, 0];
    bytes.extend([0; 8]);
    bytes.extend(65535u32.to_le_bytes());
    bytes.extend(1u32.to_le_bytes());
    for (ticks, payload) in packets {
        bytes.extend(1u32.to_le_bytes());
        bytes.extend(ticks.to_le_bytes());
        bytes.extend((payload.len() as u32).to_le_bytes());
        bytes.extend((payload.len() as u32).to_le_bytes());
        bytes.extend(payload);
    }
    bytes
}
