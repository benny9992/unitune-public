//! Package catalog extraction, separate from observed DAQ and sensor decoding.
use super::*;
use roxmltree::{Document, Node};
use std::collections::BTreeSet;
fn invalid(message: impl Into<String>) -> CaptureError {
    error("PCAP_PACKAGE_CATALOG_INVALID", message)
}
fn tag(node: Node<'_, '_>, name: &str) -> bool {
    node.is_element() && node.tag_name().namespace().is_none() && node.tag_name().name() == name
}
fn one<'a, 'input>(parent: Node<'a, 'input>, name: &str) -> Result<Node<'a, 'input>, CaptureError> {
    optional(parent, name)?
        .ok_or_else(|| invalid(format!("Expected one TuneConfig {name}; found none.")))
}
fn optional<'a, 'input>(
    parent: Node<'a, 'input>,
    name: &str,
) -> Result<Option<Node<'a, 'input>>, CaptureError> {
    let mut rows = parent.children().filter(|n| tag(*n, name));
    let first = rows.next();
    if rows.next().is_some() {
        return Err(invalid(format!("Duplicate TuneConfig {name}.")));
    }
    Ok(first)
}
fn required<'a, 'input>(node: Node<'a, 'input>, key: &str) -> Result<&'a str, CaptureError> {
    node.attribute(key)
        .ok_or_else(|| invalid(format!("Missing TuneConfig {key}.")))
}
fn unsigned(text: &str, maximum: u64) -> Result<u64, CaptureError> {
    let value = if text.to_ascii_lowercase().starts_with("0x") {
        u64::from_str_radix(text[2..].trim(), 16).ok()
    } else {
        text.trim()
            .parse::<i128>()
            .ok()
            .and_then(|v| u64::try_from(v).ok())
    };
    value
        .filter(|v| *v <= maximum)
        .ok_or_else(|| invalid("A TuneConfig unsigned address/identity is out of range."))
}
fn integer(text: &str) -> Result<i64, CaptureError> {
    text.trim().parse().map_err(|_| {
        invalid("A TuneConfig integer is outside the native signed64-bit declaration bound.")
    })
}
fn charge(bytes: &mut usize, amount: usize) -> Result<(), CaptureError> {
    *bytes = bytes.saturating_add(amount);
    if *bytes > MAX_XCP_CATALOG_BYTES {
        Err(error(
            "PCAP_PACKAGE_CATALOG_LIMIT",
            "The complete XCP catalog exceeds16MiB; no prefix is published.",
        ))
    } else {
        Ok(())
    }
}
fn encoded<T: Serialize>(value: &T) -> Result<Vec<u8>, CaptureError> {
    serde_json::to_vec(value).map_err(|e| invalid(e.to_string()))
}
pub(super) fn read(
    package_sha256: String,
    definition_record: &[u8],
    a2l_record: &[u8],
    cancelled: &dyn Fn() -> bool,
    any_firmware: bool,
) -> Result<XcpCatalog, CaptureError> {
    check(cancelled)?;
    let definition =
        SystemDefinition::from_record_with(definition_record, cancelled).map_err(invalid)?;
    let a2l =
        A2lCatalog::from_definition_with(a2l_record, &definition, cancelled).map_err(invalid)?;
    check(cancelled)?;
    let xml = &definition.definition_record()[12..];
    let text = std::str::from_utf8(xml.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(xml))
        .map_err(|_| invalid("The validated TuneConfig is not UTF8."))?;
    let doc = Document::parse_with_options(
        text,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: 2_000_000,
            ..Default::default()
        },
    )
    .map_err(|e| invalid(e.to_string()))?;
    let root = doc.root_element();
    let project = one(root, "Project")?;
    let system = one(root, "System")?;
    let target = one(system, "TargetModel")?;
    let device = one(root, "Device")?;
    let tune_data = one(device, "TuneData")?;
    let firmware_id = required(tune_data, "FirmwareID")?.to_ascii_uppercase();
    let project_name = required(project, "Name")?;
    let whole = |node, name| -> Result<u64, CaptureError> {
        unsigned(required(node, name)?, u32::MAX.into())
    };
    let seen = (
        whole(system, "VersionMajor")?,
        whole(system, "VersionMinor")?,
        whole(system, "VersionRevision")?,
        required(system, "Build")?,
        required(target, "ID")?,
        required(target, "DisplayID")?,
        whole(target, "Board")?,
    );
    let reviewed = project_name == "GPR (M130)"
        && firmware_id == REVIEWED_FIRMWARE_ID
        && seen == (1, 4, 0, "0105", "ecu60", "M130", 4);
    // The one thing the decoding itself rests on is the byte order. With
    // `any_firmware` a package of another firmware, project or ECU model
    // is read as it describes itself and marked as not reviewed.
    if a2l.summary().header.byte_order != "MSB_FIRST" || !(reviewed || any_firmware) {
        return Err(error(
            "PCAP_PACKAGE_TRANSPORT_UNSUPPORTED",
            "This package does not match the reviewed GPR (M130) 01.11.0203 PCAP transport.",
        ));
    }
    let identity = XcpIdentity {
        project: project_name.into(),
        firmware_id,
        reviewed,
        system_version: [
            ("major".into(), json!(seen.0)),
            ("minor".into(), json!(seen.1)),
            ("revision".into(), json!(seen.2)),
            ("build".into(), json!(seen.3)),
        ]
        .into_iter()
        .collect(),
        target: [
            ("id".into(), json!(seen.4)),
            ("display_id".into(), json!(seen.5)),
            ("board".into(), json!(seen.6)),
        ]
        .into_iter()
        .collect(),
        firmware_version: if reviewed {
            "01.11.0203"
        } else {
            "not reviewed"
        },
        firmware_version_source: if reviewed {
            "reviewed-native-firmware-id-profile"
        } else {
            "read-as-the-package-describes-itself"
        },
        transport_profile: TRANSPORT_PROFILE,
    };
    let mut bytes = 0;
    let mut events = BTreeMap::new();
    let mut event_ids = BTreeSet::new();
    for node in one(target, "Events")?
        .children()
        .filter(|n| tag(*n, "Event"))
    {
        check(cancelled)?;
        let index = unsigned(required(node, "Index")?, u16::MAX.into())? as u16;
        let event_id = required(node, "ID")?;
        let period = required(node, "Period")?
            .trim()
            .parse::<f64>()
            .map_err(|_| invalid("An event period is not numeric."))?;
        let rate = 1.0 / period;
        if event_id.is_empty()
            || !event_ids.insert(event_id.to_owned())
            || !period.is_finite()
            || period <= 0.0
            || !rate.is_finite()
        {
            return Err(invalid(
                "An event identity/period is invalid or duplicated.",
            ));
        }
        let row = XcpEvent {
            index,
            event_id: event_id.into(),
            display_id: node.attribute("DisplayID").unwrap_or("").into(),
            period_seconds: period,
            rate_hz: rate,
        };
        charge(&mut bytes, encoded(&row)?.len())?;
        if events.insert(index, row).is_some() {
            return Err(invalid("A TuneConfig event index is duplicated."));
        }
    }
    if events.is_empty() {
        return Err(invalid("TuneConfig event table is empty."));
    }
    let mut enums = BTreeMap::new();
    for table in root.children().filter(|n| tag(*n, "EnumTable")) {
        for node in table.children().filter(|n| tag(*n, "Enum")) {
            check(cancelled)?;
            let id = unsigned(required(node, "ID")?, u32::MAX.into())? as u32;
            let mut values = Vec::new();
            let mut seen = BTreeSet::new();
            for item in node.children().filter(|n| tag(*n, "EnumItem")) {
                check(cancelled)?;
                let value = integer(required(item, "Value")?)?;
                if !seen.insert(value) {
                    return Err(invalid("A TuneConfig enum contains a duplicate value."));
                }
                values.push(XcpEnumValue {
                    value,
                    name: required(item, "Name")?.into(),
                });
            }
            let row = XcpEnum {
                id,
                namespace: table.attribute("Namespace").unwrap_or("").into(),
                name: node.attribute("Name").unwrap_or("").into(),
                default: node.attribute("Default").unwrap_or("").into(),
                values,
            };
            charge(&mut bytes, encoded(&row)?.len())?;
            if enums.insert(id, row).is_some() {
                return Err(invalid("A TuneConfig enum ID is duplicated."));
            }
        }
    }
    let mut addresses = BTreeMap::<(u8, u32), Vec<XcpCandidate>>::new();
    let mut rows = 0usize;
    visit(
        device,
        &[],
        None,
        &mut addresses,
        &mut rows,
        &mut bytes,
        cancelled,
    )?;
    if addresses.is_empty() {
        return Err(invalid("TuneConfig address catalog is empty."));
    }
    let mut referenced = BTreeSet::new();
    let mut entries = Vec::new();
    for ((base, offset), mut candidates) in addresses {
        check(cancelled)?;
        candidates.sort_by(|a, b| {
            (
                &a.source_path,
                a.item_value.as_deref().unwrap_or(""),
                &a.semantic_type,
                &a.raw_unit,
                &a.display_unit,
                a.enum_id.map_or(-1, i64::from),
            )
                .cmp(&(
                    &b.source_path,
                    b.item_value.as_deref().unwrap_or(""),
                    &b.semantic_type,
                    &b.raw_unit,
                    &b.display_unit,
                    b.enum_id.map_or(-1, i64::from),
                ))
        });
        for candidate in &candidates {
            if let Some(id) = candidate.enum_id {
                referenced.insert(id);
            }
        }
        entries.push(XcpAddress {
            base,
            offset,
            candidates,
        });
    }
    if referenced.iter().any(|id| !enums.contains_key(id)) {
        return Err(invalid(
            "A TuneConfig catalog candidate refers to a missing enum ID.",
        ));
    }
    enums.retain(|id, _| referenced.contains(id));
    // Legacy identity sorts every nested object key and retains UTF8 text.
    // Serializing structs directly would instead bind declaration field order.
    let projection = encoded(&json!(&entries))?;
    if projection.len() > MAX_XCP_CATALOG_BYTES {
        return Err(error(
            "PCAP_PACKAGE_CATALOG_LIMIT",
            "The complete XCP catalog exceeds16MiB; no prefix is published.",
        ));
    }
    let projection_sha256 = crate::offline_file::hash(&projection);
    check(cancelled)?;
    Ok(XcpCatalog {
        package_sha256,
        definition: Arc::new(definition),
        a2l: Arc::new(a2l),
        identity,
        events: events.into_values().collect::<Vec<_>>().into(),
        enums,
        entries: entries.into(),
        projection_sha256,
    })
}
fn visit(
    node: Node<'_, '_>,
    path: &[String],
    inherited: Option<&str>,
    addresses: &mut BTreeMap<(u8, u32), Vec<XcpCandidate>>,
    rows: &mut usize,
    bytes: &mut usize,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), CaptureError> {
    check(cancelled)?;
    let mut current = path.to_vec();
    if let Some(name) = node.attribute("Name").filter(|name| !name.is_empty()) {
        current.push(name.into());
    }
    let properties = optional(node, "Properties")?;
    let mut item_value = inherited;
    if let Some(properties) = properties {
        item_value = properties
            .attribute("ItemValue")
            .filter(|v| !v.is_empty())
            .or(item_value);
        if let Some(value) = optional(properties, "Value")?
            && let Some(address) = optional(value, "Address")?
            && let Some(semantic_type) = value.attribute("Type").filter(|s| !s.is_empty())
        {
            if current.is_empty() {
                return Err(invalid("A TuneConfig address has incomplete meaning."));
            }
            let base = unsigned(required(address, "Base")?, 255)? as u8;
            let offset = unsigned(required(address, "Offset")?, u32::MAX.into())? as u32;
            let enum_id = value
                .attribute("EnumID")
                .filter(|s| !s.is_empty())
                .map(|v| unsigned(v, u32::MAX.into()).map(|v| v as u32))
                .transpose()?;
            if semantic_type == "enum" && enum_id.is_none() {
                return Err(invalid("A TuneConfig enum address has no EnumID."));
            }
            let locale = optional(properties, "DefaultLocale")?;
            let scheduling = optional(properties, "Scheduling")?;
            let unit = value.attribute("Unit").unwrap_or("");
            let row = XcpCandidate {
                source_path: current.join("."),
                item_value: item_value.map(str::to_owned),
                semantic_type: semantic_type.into(),
                storage_bytes: matches!(semantic_type, "f32" | "s32" | "u32" | "enum").then_some(4),
                raw_unit: unit.into(),
                display_unit: locale
                    .and_then(|n| n.attribute("DisplayUnit"))
                    .unwrap_or(unit)
                    .into(),
                display_dps: locale
                    .and_then(|n| n.attribute("DisplayDPS"))
                    .map(integer)
                    .transpose()?,
                enum_id,
                update_event_id: scheduling
                    .and_then(|n| n.attribute("UpdateEventId"))
                    .map(str::to_owned),
                default_log_event_id: scheduling
                    .and_then(|n| n.attribute("DefaultLogEventId"))
                    .map(str::to_owned),
            };
            *rows += 1;
            if *rows > MAX_XCP_CATALOG_ROWS {
                return Err(error(
                    "PCAP_PACKAGE_CATALOG_LIMIT",
                    "The complete XCP catalog exceeds100000 candidates; no prefix is published.",
                ));
            }
            charge(bytes, encoded(&row)?.len().saturating_add(64))?;
            addresses.entry((base, offset)).or_default().push(row);
        }
    }
    for child in node.children().filter(Node::is_element) {
        if tag(child, "Items") {
            for item in child.children().filter(Node::is_element) {
                visit(
                    item, &current, item_value, addresses, rows, bytes, cancelled,
                )?;
            }
        } else if child.tag_name().namespace().is_none()
            && child.tag_name().name().starts_with("BuiltIn.")
        {
            visit(
                child, &current, item_value, addresses, rows, bytes, cancelled,
            )?;
        }
    }
    Ok(())
}
