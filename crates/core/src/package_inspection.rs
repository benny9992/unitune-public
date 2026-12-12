//! Read-only native package inventory; no editable document or writer is created.
use crate::{Result, fail};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    fs::File,
    io::Read,
    path::Path,
};
mod comparison;
mod framing;
mod preservation;
mod schema;
pub use preservation::PreservedPackage;

#[derive(Clone, Debug)]
pub struct PackageInspection {
    pub name: String,
    pub sha256: String,
    pub byte_len: usize,
    pub project: String,
    pub xml_sha256: String,
    pub tables: Vec<PackageTable>,
    /// Stored direct parameter declarations, not a claim of current UI availability.
    pub parameters: Vec<PackageParameter>,
    pub calibration: Vec<PackageImage>,
    pub flags: Vec<PackageImage>,
    pub shadowed: Vec<PackageImage>,
    pub records: Vec<PackageRecord>,
    pub issues: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageParameter {
    pub name: String,
    pub native_type: String,
    pub unit: String,
    pub base: u8,
    pub offset: usize,
    pub bytes: Vec<u8>,
    pub declaration_sha256: String,
    pub enum_items: Vec<(String, String)>,
    pub evidence: String,
}
#[derive(Clone, Debug)]
pub struct PackageParameterDifference {
    pub name: String,
    pub before: Option<PackageParameter>,
    pub after: Option<PackageParameter>,
}
#[derive(Clone, Debug)]
pub struct PackageTable {
    pub name: String,
    pub capacity: [usize; 3],
    pub body: PackageValues,
    pub axes: Vec<PackageAxis>,
    pub declaration_sha256: String,
    pub active_shape: Option<[usize; 3]>,
}
#[derive(Clone, Debug)]
pub struct PackageAxis {
    pub name: String,
    pub max_sites: usize,
    pub values: Option<PackageValues>,
    pub enum_items: Vec<(String, String)>,
    pub declaration_sha256: String,
}
#[derive(Clone, Debug)]
pub struct PackageValues {
    pub native_type: String,
    pub unit: String,
    pub base: u8,
    pub offset: usize,
    pub words: Vec<u32>,
}
#[derive(Clone, Debug)]
pub struct PackageImage {
    pub base: u8,
    pub bytes: Vec<u8>,
    pub sha256: String,
    pub section_type: u32,
    pub path: String,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageRecord {
    pub path: String,
    pub kind: u32,
    pub role: String,
    pub metadata_key: Option<String>,
    pub byte_len: usize,
    pub sha256: String,
    pub header: [u8; 2],
    pub leaf: bool,
}
#[derive(Clone, Debug)]
pub struct PackageComparison {
    pub file_equal: bool,
    pub schema_changed: bool,
    pub summary: PackageChangeSummary,
    pub table_changes: Vec<PackageCellDifference>,
    pub parameter_changes: Vec<PackageParameterDifference>,
    pub record_changes: Vec<PackageRecordDifference>,
    pub byte_changes: Vec<PackageByteDifference>,
    pub table_metadata_changes: Vec<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PackageChangeSummary {
    pub body_words: usize,
    pub axis_words: usize,
    pub flag_bytes: usize,
    pub unmapped_bytes: usize,
    pub table_declarations: usize,
    pub metadata_records: usize,
    pub opaque_records: usize,
    pub structural_records: usize,
    pub representation_records: usize,
}
#[derive(Clone, Debug)]
pub struct PackageCellDifference {
    pub table: String,
    pub part: String,
    pub index: usize,
    pub coordinates: [usize; 3],
    pub before: Option<u32>,
    pub after: Option<u32>,
}
#[derive(Clone, Debug)]
pub struct PackageRecordDifference {
    pub path: String,
    pub role: String,
    pub before: Option<PackageRecord>,
    pub after: Option<PackageRecord>,
}
#[derive(Clone, Debug)]
pub struct PackageByteDifference {
    pub region: String,
    pub base: u8,
    pub offset: usize,
    pub before: Option<u8>,
    pub after: Option<u8>,
}
impl PackageInspection {
    pub fn from_bytes(bytes: &[u8], name: impl Into<String>) -> Result<Self> {
        Self::from_bytes_with(bytes, name, &|| false)
    }
    pub fn from_bytes_with(
        bytes: &[u8],
        name: impl Into<String>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self> {
        let (tree, preamble) = framing::parse_with(bytes, cancelled)?;
        let mut entries = Vec::new();
        let mut records = Vec::new();
        records.push(PackageRecord {
            path: "@preamble".into(),
            kind: 0,
            role: "representation".into(),
            metadata_key: None,
            byte_len: if preamble { 4 } else { 0 },
            sha256: hash(if preamble { &bytes[..4] } else { &[] }),
            header: [0, 0],
            leaf: true,
        });
        walk(
            &tree,
            "root".into(),
            false,
            None,
            &mut entries,
            &mut records,
        )?;
        for e in &entries {
            if e.node.kind == 0x0100000a {
                let pair = e.node.direct().collect::<Vec<_>>();
                if pair.len() == 2
                    && let Some(key) = text(pair[0])
                    && let Some(target) = entries.iter().find(|v| std::ptr::eq(v.node, pair[1]))
                {
                    records[target.record].role = if key == "_objs.prop" {
                        "presentation"
                    } else {
                        "metadata"
                    }
                    .into();
                    records[target.record].metadata_key = Some(key);
                }
            }
        }
        let xmls = entries
            .iter()
            .filter(|e| e.node.kind == 0x0201002c)
            .collect::<Vec<_>>();
        if xmls.len() != 1 {
            return Err(fail("Package requires exactly one TuneConfig record"));
        }
        let xml = xmls[0].node.bytes();
        let schema = schema::parse_with(xml, cancelled)?;
        records[xmls[0].record].role = "tune-schema".into();
        let a2ls = entries
            .iter()
            .filter(|e| e.node.kind == 0x0201002d)
            .collect::<Vec<_>>();
        if a2ls.len() != 1 {
            return Err(fail("Package requires one A2L byte-order declaration"));
        }
        let a2l = std::str::from_utf8(a2ls[0].node.bytes())
            .map_err(|_| fail("A2L declaration must be UTF-8"))?;
        let tokens = a2l.split_whitespace().collect::<Vec<_>>();
        let orders = tokens
            .windows(2)
            .filter(|v| v[0] == "BYTE_ORDER")
            .map(|v| v[1])
            .collect::<Vec<_>>();
        if orders.is_empty() || orders.iter().any(|v| *v != "MSB_FIRST") {
            return Err(fail("Unsupported or missing declared MSB_FIRST byte order"));
        }
        records[a2ls[0].record].role = "a2l".into();
        let mut groups: BTreeMap<String, ImageParts<'_>> = BTreeMap::new();
        for e in &entries {
            if e.node.kind == 0x0200000a {
                let descriptor = unique_child(e.node, 0x0201000a)?;
                let payload = unique_child(e.node, 0x00010007)?;
                if descriptor.bytes().len() != 68 {
                    return Err(fail("Unsupported memory descriptor shape"));
                }
                let context = e
                    .section
                    .as_ref()
                    .ok_or_else(|| fail("Memory item has no section address space"))?;
                let start =
                    u32::from_be_bytes(descriptor.bytes()[..4].try_into().expect("four bytes"))
                        as usize;
                let group = groups
                    .entry(context.path.clone())
                    .or_insert_with(|| ImageParts {
                        context: context.clone(),
                        flag: e.flag,
                        parts: Vec::new(),
                    });
                if group.flag != e.flag {
                    return Err(fail("Inconsistent memory group flag context"));
                }
                group.parts.push((start, payload.bytes()));
                records[e.record].role = if e.flag {
                    "flags-container"
                } else {
                    "calibration-container"
                }
                .into();
                for (node, role) in [
                    (
                        descriptor,
                        if e.flag {
                            "flags-descriptor"
                        } else {
                            "calibration-descriptor"
                        },
                    ),
                    (
                        payload,
                        if e.flag {
                            "flags-payload"
                        } else {
                            "calibration-payload"
                        },
                    ),
                ] {
                    if let Some(entry) = entries.iter().find(|v| std::ptr::eq(v.node, node)) {
                        records[entry.record].role = role.into();
                    }
                }
            }
        }
        let mut candidates = Vec::new();
        let mut flags = Vec::new();
        for (_, mut group) in groups {
            group.parts.sort_by_key(|p| p.0);
            let mut end = 0usize;
            for (start, data) in &group.parts {
                if *start != end {
                    return Err(fail(
                        "Overlapping or gapped memory segments are unsupported",
                    ));
                }
                end = end
                    .checked_add(data.len())
                    .ok_or_else(|| fail("Memory image length overflow"))?;
            }
            if end > framing::MAX_BYTES
                || schema
                    .sections
                    .get(&group.context.base)
                    .is_none_or(|size| *size != end)
            {
                return Err(fail("Memory image does not cover its declared section"));
            }
            let mut data = Vec::with_capacity(end);
            for (_, part) in group.parts {
                data.extend_from_slice(part);
            }
            let image = PackageImage {
                base: group.context.base,
                sha256: hash(&data),
                bytes: data,
                section_type: group.context.kind,
                path: group.context.path,
            };
            if group.flag {
                flags.push(image);
            } else {
                candidates.push(image);
            }
        }
        let mut calibration = Vec::new();
        let mut shadowed = Vec::new();
        let bases = candidates
            .iter()
            .map(|m| m.base)
            .collect::<std::collections::BTreeSet<_>>();
        for base in bases {
            let mut group = candidates
                .iter()
                .filter(|m| m.base == base)
                .cloned()
                .collect::<Vec<_>>();
            if group.len() == 1 {
                calibration.push(group.remove(0));
            } else if group.len() == 2
                && group
                    .iter()
                    .filter(|m| m.section_type == 0x02000007)
                    .count()
                    == 1
                && group
                    .iter()
                    .filter(|m| m.section_type == 0x02000041)
                    .count()
                    == 1
            {
                for image in group {
                    if image.section_type == 0x02000007 {
                        calibration.push(image);
                    } else {
                        shadowed.push(image);
                    }
                }
            } else {
                return Err(fail("Ambiguous current calibration memory images"));
            }
        }
        if calibration.is_empty() {
            return Err(fail("Package contains no calibration image"));
        }
        flags.sort_by_key(|m| m.base);
        if flags.windows(2).any(|m| m[0].base == m[1].base) {
            return Err(fail("Ambiguous flag memory images"));
        }
        if cancelled() {
            return Err(fail("Package read cancelled"));
        }
        let tables = schema::tables(&schema, &calibration)?;
        let (parameters, issues) = schema::parameters(&schema, &calibration, &hash(xml))?;
        if cancelled() {
            return Err(fail("Package read cancelled"));
        }
        Ok(Self {
            name: name.into(),
            sha256: hash(bytes),
            byte_len: bytes.len(),
            project: schema.project,
            xml_sha256: hash(xml),
            tables,
            parameters,
            calibration,
            flags,
            shadowed,
            records,
            issues,
        })
    }
    pub fn load_file(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let bytes = read_file(path)?;
        let result = Self::from_bytes(
            &bytes,
            path.file_name().unwrap_or_default().to_string_lossy(),
        )?;
        if hash(&read_file(path)?) != result.sha256 {
            return Err(fail("Package input changed during read"));
        }
        Ok(result)
    }
}
pub fn compare_packages(
    before: &PackageInspection,
    after: &PackageInspection,
) -> Result<PackageComparison> {
    compare_packages_with(before, after, &|| false)
}
/// Complete bounded review, with cooperative cancellation and no partial result.
pub fn compare_packages_with(
    before: &PackageInspection,
    after: &PackageInspection,
    cancelled: &dyn Fn() -> bool,
) -> Result<PackageComparison> {
    comparison::compare(before, after, cancelled)
}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn read_file(path: &Path) -> Result<Vec<u8>> {
    let file = File::open(path).map_err(|e| fail(format!("Cannot open package: {e}")))?;
    if file.metadata().map_err(|e| fail(e.to_string()))?.len() > framing::MAX_BYTES as u64 {
        return Err(fail("Package input exceeds64MiB limit"));
    }
    let mut bytes = Vec::new();
    file.take(framing::MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| fail(format!("Cannot read package: {e}")))?;
    if bytes.len() > framing::MAX_BYTES {
        return Err(fail("Package input exceeds64MiB limit"));
    }
    Ok(bytes)
}
fn text(node: &framing::Node) -> Option<String> {
    let bytes = node.bytes();
    if bytes.len() > 2048 {
        return None;
    }
    let value = std::str::from_utf8(bytes).ok()?;
    if value
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n'))
    {
        return None;
    }
    Some(value.into())
}
fn unique_child(node: &framing::Node, kind: u32) -> Result<&framing::Node> {
    let children = node.direct().filter(|n| n.kind == kind).collect::<Vec<_>>();
    if children.len() != 1 {
        return Err(fail(format!(
            "Missing or ambiguous memory child {kind:08x}"
        )));
    }
    Ok(children[0])
}
#[derive(Clone)]
struct Section {
    path: String,
    kind: u32,
    base: u8,
}
struct Entry<'a> {
    node: &'a framing::Node,
    section: Option<Section>,
    flag: bool,
    record: usize,
}
struct ImageParts<'a> {
    context: Section,
    flag: bool,
    parts: Vec<(usize, &'a [u8])>,
}
fn walk<'a>(
    raw: &'a framing::Node,
    path: String,
    flag: bool,
    section: Option<Section>,
    entries: &mut Vec<Entry<'a>>,
    records: &mut Vec<PackageRecord>,
) -> Result<()> {
    let mut wrapper = raw;
    let mut layer = 0;
    while let Some(decoded) = wrapper.decoded.as_deref() {
        records.push(PackageRecord {
            path: format!("{path}@compression[{layer}]"),
            kind: wrapper.kind,
            role: "representation".into(),
            metadata_key: None,
            byte_len: wrapper.bytes().len(),
            sha256: hash(wrapper.bytes()),
            header: wrapper.header,
            leaf: false,
        });
        wrapper = decoded;
        layer += 1;
    }
    let node = raw.logical();
    let flag = flag
        || node.kind == 0x01000003
            && node.child(0x01000009).is_some_and(|properties| {
                properties.direct().any(|pair| {
                    let parts = pair.direct().collect::<Vec<_>>();
                    pair.kind == 0x0100000a
                        && parts.len() == 2
                        && text(parts[0]).as_deref() == Some("name")
                        && text(parts[1]).as_deref() == Some("cal_flags.bin")
                })
            });
    let section = if let Some(info) = node.child(0x02010009) {
        if info.bytes().len() != 4 {
            return Err(fail("Unsupported section info shape"));
        }
        Some(Section {
            path: path.clone(),
            kind: node.kind,
            base: info.bytes()[0],
        })
    } else {
        section
    };
    let record = records.len();
    records.push(PackageRecord {
        path: path.clone(),
        kind: node.kind,
        role: "opaque".into(),
        metadata_key: None,
        byte_len: node.bytes().len(),
        sha256: hash(node.bytes()),
        header: node.header,
        leaf: node.children.is_none(),
    });
    entries.push(Entry {
        node,
        section: section.clone(),
        flag,
        record,
    });
    let mut ordinals = HashMap::new();
    for child in node.children.iter().flatten() {
        let ordinal = ordinals.entry(child.kind).or_insert(0);
        let key = format!("{path}/{:x}[{}]", child.kind, *ordinal);
        *ordinal += 1;
        walk(child, key, flag, section.clone(), entries, records)?;
    }
    Ok(())
}
