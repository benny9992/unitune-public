//! Wholly synthetic, structurally valid Mo/XZ/zlib/Piglog test sources.
use serde_json::json;
use std::io::Write;
// Wholly synthetic declaration fixture copied from existing synthetic package support.
const BASE_DEFINITION: &str = include_str!("synthetic_definition.xml");
pub struct Sources {
    pub archive: Vec<u8>,
    pub tune: Vec<u8>,
    pub capture: Vec<u8>,
    pub system: Vec<u8>,
}
pub fn crc(bytes: &[u8]) -> u32 {
    let mut value = u32::MAX;
    for byte in bytes {
        value ^= u32::from(*byte);
        for _ in 0..8 {
            value = (value >> 1) ^ if value & 1 != 0 { 0xedb88320 } else { 0 };
        }
    }
    !value
}
pub fn record(encoding: u16, kind: u16, body: &[u8]) -> Vec<u8> {
    let mut v = b"Mo\0\0".to_vec();
    v.extend(encoding.to_be_bytes());
    v.extend(kind.to_be_bytes());
    v.extend((body.len() as u32).to_be_bytes());
    v.extend(body);
    v
}
fn children(rows: &[Vec<u8>]) -> Vec<u8> {
    let mut v = vec![];
    for r in rows {
        v.extend(r);
        v.resize(v.len().next_multiple_of(4), 0);
    }
    v
}
fn name(value: &str) -> Vec<u8> {
    record(
        0x100,
        9,
        &children(&[record(
            0x100,
            10,
            &children(&[record(3, 1, b"Name"), record(3, 1, value.as_bytes())]),
        )]),
    )
}
fn vli(mut value: usize) -> Vec<u8> {
    let mut v = vec![];
    loop {
        let mut byte = (value & 127) as u8;
        value >>= 7;
        if value > 0 {
            byte |= 128;
        }
        v.push(byte);
        if value == 0 {
            return v;
        }
    }
}
fn xz(data: &[u8]) -> Vec<u8> {
    let mut stream = b"\xfd7zXZ\0".to_vec();
    stream.extend([0, 1]);
    stream.extend(crc(&[0, 1]).to_le_bytes());
    let header = [2, 0, 0x21, 1, 0, 0, 0, 0];
    let mut block = header.to_vec();
    block.extend(crc(&header).to_le_bytes());
    let mut compressed = vec![];
    for (index, chunk) in data.chunks(65536).enumerate() {
        compressed.push(if index == 0 { 1 } else { 2 });
        compressed.extend(((chunk.len() - 1) as u16).to_be_bytes());
        compressed.extend(chunk);
    }
    compressed.push(0);
    let unpadded = 12 + compressed.len() + 4;
    block.extend(&compressed);
    block.resize(block.len().next_multiple_of(4), 0);
    block.extend(crc(data).to_le_bytes());
    stream.extend(block);
    let mut index = vec![0, 1];
    index.extend(vli(unpadded));
    index.extend(vli(data.len()));
    index.resize(index.len().next_multiple_of(4), 0);
    index.extend(crc(&index).to_le_bytes());
    let backward = index.len() / 4 - 1;
    stream.extend(index);
    let mut footer = (backward as u32).to_le_bytes().to_vec();
    footer.extend([0, 1]);
    stream.extend(crc(&footer).to_le_bytes());
    stream.extend(footer);
    stream.extend(b"YZ");
    stream
}
pub fn archive(definition_xml: &str) -> Vec<u8> {
    archive_with_records(definition_xml, &[])
}
pub fn archive_with_records(definition_xml: &str, records: &[Vec<u8>]) -> Vec<u8> {
    let mut content = b"SYNTHETIC ONLY\0".to_vec();
    content.extend(xz(&record(0x201, 0x2c, definition_xml.as_bytes())));
    for extra in records {
        content.extend(xz(extra));
    }
    let package = record(0x100, 14, &content);
    let root = record(0x100, 20, &package);
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&root).unwrap();
    let compressed = encoder.finish().unwrap();
    let mut result = b"\xff\xff\0\0Mo\0\x1e\x01\0\0\x14".to_vec();
    result.extend((compressed.len() as u32 + 4).to_be_bytes());
    result.extend((root.len() as u32).to_be_bytes());
    result.extend(compressed);
    result
}
pub fn definition() -> String {
    let mut xml = BASE_DEFINITION
        .replace(
            "<TargetModel ID=\"synthetic\"/>",
            "<TargetModel ID=\"synthetic\" DisplayID=\"SYNTHETIC\" Board=\"board\"/>",
        )
        .replace(
            "<Value Type=\"f32\" Unit=\"deg/s\"/>",
            "<Value Type=\"f32\" Unit=\"deg/s\"><Address Base=\"0\" Offset=\"0x100\"/></Value>",
        )
        .replace(
            "<Value Type=\"f32\" Unit=\"Pa\"/>",
            "<Value Type=\"f32\" Unit=\"Pa\"><Address Base=\"0\" Offset=\"0x200\"/></Value>",
        );
    let extra=["Exhaust.Lambda.Normalised","Fuel.Mixture Aim.Value"].map(|name|format!("<BuiltIn.Channel Name=\"{name}\"><Properties><Value Type=\"f32\" Unit=\"LA\"><Address Base=\"0\" Offset=\"0x300\"/></Value></Properties></BuiltIn.Channel>")).concat();
    let at = xml.rfind("</Items></Device>").unwrap();
    xml.insert_str(at, &extra);
    xml
}
pub fn a2l() -> Vec<u8> {
    record(0x201,0x2d,br#"ASAP2_VERSION 1 71
/begin PROJECT SYNTHETIC "No ECU"
 /begin MODULE SYNTHETIC ""
  BYTE_ORDER MSB_FIRST
  /begin COMPU_METHOD PRESSURE_UNIT "" IDENTICAL "%9" "Pa" /end COMPU_METHOD
  /begin MEASUREMENT Inlet.Manifold.Pressure "SYNTHETIC private A2L measurement description" FLOAT32_IEEE PRESSURE_UNIT 1 0 0 1e300
   ECU_ADDRESS 0x100
  /end MEASUREMENT
 /end MODULE
/end PROJECT
"#)
}
pub fn tune() -> Vec<u8> {
    let mut output = "<Configuration Synthetic=\"true\"><Group Name=\"\">".to_owned();
    for (name, unit, enum_axis) in [
        ("Engine.Efficiency.Value", "ratio", false),
        ("Fuel.Mixture Aim.Main", "LA", true),
    ] {
        output.push_str(&format!("<Table Name=\"{name}\"><X><Cells Type=\"f32\" Unit=\"deg/s\"><Cell Site=\"0,0,0\">0</Cell><Cell Site=\"1,0,0\">3000</Cell></Cells></X><Y><Cells Type=\"f32\" Unit=\"Pa\"><Cell Site=\"0,0,0\">0</Cell><Cell Site=\"0,1,0\">100000</Cell><Cell Site=\"0,2,0\">0</Cell></Cells></Y>"));
        if enum_axis {
            output.push_str("<Z><Cells Type=\"enum\" Unit=\"\"><Cell Site=\"0,0,0\">0</Cell><Cell Site=\"0,0,1\">1</Cell></Cells></Z>");
        } else {
            output.push_str("<Z><Cells Type=\"f32\" Unit=\"Pa\"><Cell Site=\"0,0,0\">5000</Cell><Cell Site=\"0,0,1\">10000</Cell></Cells></Z>");
        }
        output.push_str(&format!("<Body><Cells Type=\"f32\" Unit=\"{unit}\">"));
        for z in 0..2 {
            for y in 0..3 {
                for x in 0..2 {
                    output.push_str(&format!("<Cell Site=\"{x},{y},{z}\">0.5</Cell>"));
                }
            }
        }
        output.push_str("</Cells></Body></Table>");
    }
    output.push_str("</Group></Configuration>");
    output.into_bytes()
}
pub fn capture() -> Vec<u8> {
    let mut payload = vec![];
    let mut blocks = vec![];
    let mut channels = vec![];
    for (id, path, unit) in [
        ("speed", "Engine.Speed.Reference.Engine Speed", "rpm"),
        ("pressure", "Inlet.Manifold.Pressure.Value", "kPa"),
        ("lambda", "Exhaust.Lambda.Normalised", "LA"),
        ("aim", "Fuel.Mixture Aim.Value", "LA"),
    ] {
        let raw = [1_f32, 2_f32]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<_>>();
        blocks.push(json!({"id":id,"offset":payload.len(),"length":raw.len(),"crc32":format!("{:08x}",crc(&raw))}));
        payload.extend(raw);
        channels.push(json!({"id":id,"name":format!("SYNTHETIC {id}"),"clock_id":"clock","sample_count":2,"unit":unit,"source_storage":{"type":"f32","endian":"le","block":id},"canonical_storage":{"type":"f32","endian":"le","block":id},"validity":{"encoding":"u8","valid_value":1,"block":"valid"},"source_path":path}));
    }
    blocks.push(json!({"id":"valid","offset":payload.len(),"length":2,"crc32":format!("{:08x}",crc(&[1,2]))}));
    payload.extend([1, 2]);
    payload.resize(payload.len().next_multiple_of(8), 0);
    let manifest = json!({"format":"piggie.piglog","version":1,"source":{"name":"SYNTHETIC","sha256":"a".repeat(64)},"data_policy":{"interpolation":"none","extrapolation":"none","common_span_clipping":"none"},"blocks":blocks,"clocks":[{"id":"clock","kind":"dense_integer_grid","rate_hz":1000,"grid_count":2}],"channels":channels});
    let raw = manifest.to_string().into_bytes();
    let mut out = b"PIGLOG1\n".to_vec();
    out.extend((raw.len() as u32).to_le_bytes());
    out.extend(crc(&raw).to_le_bytes());
    out.extend(raw);
    out.resize(out.len().next_multiple_of(8), 0);
    out.extend(payload);
    out
}
pub fn capture_changed(change: impl FnOnce(&mut serde_json::Value)) -> Vec<u8> {
    capture_changed_blocks(|manifest, _| change(manifest))
}
pub fn capture_changed_blocks(
    change: impl FnOnce(&mut serde_json::Value, &mut Vec<(String, Vec<u8>)>),
) -> Vec<u8> {
    capture_bytes_changed_blocks(&capture(), change)
}
pub fn capture_bytes_changed_blocks(
    original: &[u8],
    change: impl FnOnce(&mut serde_json::Value, &mut Vec<(String, Vec<u8>)>),
) -> Vec<u8> {
    let length = u32::from_le_bytes(original[8..12].try_into().unwrap()) as usize;
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&original[16..16 + length]).unwrap();
    let original_payload = &original[(16 + length).next_multiple_of(8)..];
    let mut blocks = manifest["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| {
            let at = b["offset"].as_u64().unwrap() as usize;
            let len = b["length"].as_u64().unwrap() as usize;
            (
                b["id"].as_str().unwrap().to_owned(),
                original_payload[at..at + len].to_vec(),
            )
        })
        .collect::<Vec<_>>();
    change(&mut manifest, &mut blocks);
    let mut payload = vec![];
    let mut directory = vec![];
    for (id, bytes) in blocks {
        directory.push(json!({"id":id,"offset":payload.len(),"length":bytes.len(),"crc32":format!("{:08x}",crc(&bytes))}));
        payload.extend(bytes);
        payload.resize(payload.len().next_multiple_of(8), 0);
    }
    manifest["blocks"] = json!(directory);
    let raw = serde_json::to_vec(&manifest).unwrap();
    let mut result = b"PIGLOG1\n".to_vec();
    result.extend((raw.len() as u32).to_le_bytes());
    result.extend(crc(&raw).to_le_bytes());
    result.extend(raw);
    result.resize(result.len().next_multiple_of(8), 0);
    result.extend(payload);
    result
}
pub fn xcp_capture() -> Vec<u8> {
    capture_changed_blocks(|manifest, blocks| {
        let origin = 9007199254740993_u64;
        manifest["source"]["format"] = json!("motec.m1.xcp-on-ethernet-pcap");
        manifest["source"]["capture"] = json!({"sha256":"c".repeat(64),"format":"PCAP"});
        blocks.push((
            "ticks".into(),
            [0_u64, 20].into_iter().flat_map(u64::to_le_bytes).collect(),
        ));
        let mut timing = json!({"transport":"xcp-on-ethernet-udp","common_origin_capture_timestamp_nanoseconds":origin.to_string(),"session_routes":[{"session_index":1,"client_port":1000,"service_port":5555,"daq":1,"odt":0,"rate_hz":100,"event":20,"event_name":"SYNTHETIC event","prescaler":1}]});
        for (name, kind, width, values) in [
            ("capture_timestamp", "u64", 8, [origin, origin + 20]),
            ("ecu_timestamp_raw", "u32", 4, [500, 501]),
            ("xcp_counter", "u16", 2, [10, 11]),
            ("cycle_counter", "u8", 1, [1, 2]),
            ("packet_index", "u32", 4, [100, 101]),
            ("source_record_offset", "u64", 8, [200, 250]),
            ("session_index", "u32", 4, [1, 1]),
            ("client_port", "u16", 2, [1000, 1000]),
            ("service_port", "u16", 2, [5555, 5555]),
            ("daq", "u16", 2, [1, 1]),
            ("odt", "u8", 1, [0, 0]),
        ] {
            let bytes = values
                .into_iter()
                .flat_map(|v| v.to_le_bytes()[..width].to_vec())
                .collect();
            blocks.push((name.into(), bytes));
            timing[name] = json!({"type":kind,"endian":"le","block":name});
        }
        timing["capture_timestamp"]["unit"] = json!("ns-since-unix-epoch");
        manifest["clocks"][0] = json!({"id":"clock","kind":"sparse_integer_grid_u64","rate_hz":1000000000,"grid_count":21,"index_block":"ticks","index_endian":"le","source_rate_hz":100,"source_rates_hz":[100],"source_rate_changed_between_sessions":false,"time_origin":"first-selected-xcp-capture-sample","source_timing":timing});
    })
}
pub fn system() -> Vec<u8> {
    let xml=b"<hardware major=\"1\" minor=\"4\" release=\"0\"><ecus><ecu id=\"synthetic\" display=\"SYNTHETIC\" board=\"board\"/></ecus></hardware>";
    let file = record(
        0x100,
        3,
        &children(&[name("hardware.xml"), record(3, 2, xml)]),
    );
    record(
        0x100,
        4,
        &children(&[record(0x100, 8, &children(&[name("1.4.0.0000"), file]))]),
    )
}
pub fn sources() -> Sources {
    Sources {
        archive: archive(&definition()),
        tune: tune(),
        capture: capture(),
        system: system(),
    }
}
