//! Read-only observed M1 system metadata, bound to one exact package definition.
use roxmltree::{Document, Node};
use serde::Serialize;
mod resources;
pub use resources::{FixedResourceReview, ResourceIssue, ResourceRow};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    sync::Arc,
};
const MAX_SOURCE: usize = 16 * 1024 * 1024;
const MAX_DEFINITION: usize = 32 * 1024 * 1024;
const MAX_XML: usize = 8 * 1024 * 1024;
const MAX_RECORDS: usize = 100_000;
// Additional native resource bound, never a metadata truncation policy.
const MAX_METADATA: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SystemRecord {
    pub offset: usize,
    pub flags: u16,
    pub encoding: u16,
    pub kind: u16,
    pub body_offset: usize,
    pub end: usize,
    pub body_size: usize,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MetadataEntry {
    pub key: String,
    pub text: Option<String>,
    pub raw_body_hex: String,
    pub value_record: SystemRecord,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SystemContext {
    pub version: [u32; 4],
    pub target: BTreeMap<String, String>,
    pub system_attributes: BTreeMap<String, String>,
    pub target_attributes: BTreeMap<String, String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SystemEnvelope {
    pub wrapper: SystemRecord,
    pub content: SystemRecord,
    pub marker: SystemRecord,
    pub signature_verified: bool,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SystemProvenance {
    pub source_sha256: String,
    pub source_bytes: usize,
    pub package_definition_sha256: String,
    pub source_envelopes: Vec<SystemEnvelope>,
    pub version_name: String,
    pub version_metadata: MetadataEntry,
    pub hardware_name_metadata: Vec<MetadataEntry>,
    pub file_container_offset: usize,
    pub xml_record_offset: usize,
    pub xml_body_offset: usize,
    pub xml_bytes: usize,
    pub xml_sha256: String,
    pub signature_verified: bool,
    pub package_context: SystemContext,
    pub hardware_attributes: BTreeMap<String, String>,
    pub target_attributes: BTreeMap<String, String>,
    pub target_xml_path: String,
}
#[derive(Debug, Clone)]
pub struct SystemMetadata {
    source: Arc<[u8]>,
    definition: Arc<[u8]>,
    xml_range: Range<usize>,
    provenance: SystemProvenance,
}
/// A validated immutable definition token, constructed only from its original record.
#[derive(Debug, Clone)]
pub struct SystemDefinition {
    bytes: Arc<[u8]>,
    context: Arc<SystemContext>,
    sha256: String,
    locale: Option<String>,
}
impl SystemDefinition {
    pub fn from_record_with(record: &[u8], cancelled: &dyn Fn() -> bool) -> Result<Self, String> {
        require(
            (12..=MAX_DEFINITION).contains(&record.len()),
            "SYSTEM_DEFINITION_BOUND",
            "Expected a bounded original definition record.",
        )?;
        check(cancelled)?;
        let mut parser = Records::new(record, cancelled);
        let header = parser.record(0, record.len())?;
        require(
            (header.flags, header.encoding, header.kind) == (0, 0x201, 0x2c),
            "SYSTEM_DEFINITION_RECORD",
            "Expected the original Mo TuneConfig definition record.",
        )?;
        span(record, &header)?;
        let text = xml_text(
            &record[header.body_offset..header.end],
            MAX_DEFINITION,
            "SYSTEM_DEFINITION_XML",
        )?;
        let doc = definition_xml(text, cancelled)?;
        let context = package_context(&doc)?;
        check(cancelled)?;
        Ok(Self {
            bytes: Arc::from(record),
            context: Arc::new(context),
            sha256: crate::offline_file::hash(record),
            locale: doc.root_element().attribute("Locale").map(str::to_owned),
        })
    }
    pub fn definition_record(&self) -> &[u8] {
        &self.bytes
    }
    pub fn context(&self) -> &SystemContext {
        &self.context
    }
    pub fn sha256(&self) -> &str {
        &self.sha256
    }
    /// Literal encoding declaration in the validated original TuneConfig root.
    pub fn locale(&self) -> Option<&str> {
        self.locale.as_deref()
    }
}
impl SystemMetadata {
    pub fn from_bytes_with(
        source: &[u8],
        definition_record: &[u8],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, String> {
        require(
            (12..=MAX_SOURCE).contains(&source.len()),
            "SYSTEM_SOURCE_BOUND",
            "Expected12bytes to16MiB of immutable system source.",
        )?;
        let definition = SystemDefinition::from_record_with(definition_record, cancelled)?;
        Self::from_definition_with(source, &definition, cancelled)
    }
    pub fn fixed_resources_with(
        &self,
        configuration: &[u8],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<FixedResourceReview, String> {
        resources::review(self, configuration, cancelled)
    }
    pub fn from_definition_with(
        source: &[u8],
        definition: &SystemDefinition,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, String> {
        require(
            (12..=MAX_SOURCE).contains(&source.len()),
            "SYSTEM_SOURCE_BOUND",
            "Expected12bytes to16MiB of immutable system source.",
        )?;
        check(cancelled)?;
        let context = definition.context();
        let mut parser = Records::new(source, cancelled);
        let top = parser.record(0, source.len())?;
        require(
            (top.encoding, top.kind) == (0x100, 4),
            "SYSTEM_CONTAINER_UNSUPPORTED",
            "Unsupported system root.",
        )?;
        span(source, &top)?;
        let mut found = vec![];
        let mut envelopes = vec![];
        parser.visit(&top, &top, &mut vec![], 0, &mut found, &mut envelopes)?;
        require(
            found.len() == 1,
            "SYSTEM_HARDWARE_IDENTITY",
            "Expected exactly one hardware.xml declaration.",
        )?;
        let candidate = found.pop().unwrap();
        let version_name = candidate
            .version
            .text
            .as_deref()
            .ok_or("SYSTEM_VERSION_IDENTITY: Missing explicit version text")?;
        let actual_version =
            version(version_name).ok_or("SYSTEM_VERSION_IDENTITY: Invalid enclosing version")?;
        require(
            actual_version == context.version,
            "SYSTEM_VERSION_MISMATCH",
            "Internal system version differs from package.",
        )?;
        let range = candidate.payload.body_offset..candidate.payload.end;
        let text = xml_text(&source[range.clone()], MAX_XML, "SYSTEM_XML_BOUND")?;
        let hardware = xml(text, cancelled)?;
        let root = hardware.root_element();
        require(
            tag(root, "hardware"),
            "SYSTEM_XML_ROOT",
            "Expected unqualified hardware metadata.",
        )?;
        let actual =
            ["major", "minor", "release"].map(|key| root.attribute(key).and_then(component));
        require(
            actual
                == context.version[..3]
                    .iter()
                    .copied()
                    .map(Some)
                    .collect::<Vec<_>>()
                    .as_slice(),
            "SYSTEM_XML_VERSION_MISMATCH",
            "Hardware root version differs from package.",
        )?;
        let targets = root
            .children()
            .filter(|n| tag(*n, "ecus"))
            .flat_map(|n| n.children().filter(|n| tag(*n, "ecu")))
            .filter(|n| {
                context
                    .target
                    .iter()
                    .all(|(k, v)| n.attribute(k.as_str()) == Some(v.as_str()))
            })
            .collect::<Vec<_>>();
        require(
            targets.len() == 1,
            "SYSTEM_TARGET_IDENTITY",
            "Expected exactly one exact target declaration.",
        )?;
        let target = targets[0];
        let provenance = SystemProvenance {
            source_sha256: crate::offline_file::hash(source),
            source_bytes: source.len(),
            package_definition_sha256: definition.sha256.clone(),
            source_envelopes: envelopes,
            version_name: version_name.into(),
            version_metadata: candidate.version,
            hardware_name_metadata: candidate.entries,
            file_container_offset: candidate.container.offset,
            xml_record_offset: candidate.payload.offset,
            xml_body_offset: range.start,
            xml_bytes: range.len(),
            xml_sha256: crate::offline_file::hash(&source[range.clone()]),
            signature_verified: false,
            package_context: context.clone(),
            hardware_attributes: attributes(root),
            target_attributes: attributes(target),
            target_xml_path: xml_path(target),
        };
        check(cancelled)?;
        Ok(Self {
            source: Arc::from(source),
            definition: definition.bytes.clone(),
            xml_range: range,
            provenance,
        })
    }
    pub fn source_bytes(&self) -> &[u8] {
        &self.source
    }
    pub fn definition_record(&self) -> &[u8] {
        &self.definition
    }
    pub fn xml_bytes(&self) -> &[u8] {
        &self.source[self.xml_range.clone()]
    }
    pub fn provenance(&self) -> &SystemProvenance {
        &self.provenance
    }
}

fn require(ok: bool, code: &str, detail: &str) -> Result<(), String> {
    if ok {
        Ok(())
    } else {
        Err(format!("{code}: {detail}"))
    }
}
fn check(cancelled: &dyn Fn() -> bool) -> Result<(), String> {
    require(
        !cancelled(),
        "SYSTEM_CANCELLED",
        "System metadata inspection cancelled.",
    )
}
fn span(data: &[u8], record: &SystemRecord) -> Result<(), String> {
    require(
        (data.len() == record.end || data.len() == record.end.next_multiple_of(4))
            && data[record.end..].iter().all(|b| *b == 0),
        "SYSTEM_ROOT_SPAN",
        "Unrecognized trailing data.",
    )
}
struct Candidate {
    payload: SystemRecord,
    version: MetadataEntry,
    entries: Vec<MetadataEntry>,
    container: SystemRecord,
}
struct Records<'a> {
    data: &'a [u8],
    cancelled: &'a dyn Fn() -> bool,
    seen: BTreeSet<usize>,
    metadata_size: usize,
}
impl<'a> Records<'a> {
    fn new(data: &'a [u8], cancelled: &'a dyn Fn() -> bool) -> Self {
        Self {
            data,
            cancelled,
            seen: BTreeSet::new(),
            metadata_size: 0,
        }
    }
    fn record(&mut self, offset: usize, limit: usize) -> Result<SystemRecord, String> {
        check(self.cancelled)?;
        require(
            offset.checked_add(12).is_some_and(|end| end <= limit)
                && limit <= self.data.len()
                && self.data.get(offset..offset + 2) == Some(b"Mo"),
            "SYSTEM_RECORD_HEADER",
            "Invalid or truncated record header.",
        )?;
        self.seen.insert(offset);
        require(
            self.seen.len() <= MAX_RECORDS,
            "SYSTEM_RECORD_BOUND",
            "Record tree exceeds100000 records.",
        )?;
        let word = |at| u16::from_be_bytes(self.data[at..at + 2].try_into().unwrap());
        let size =
            u32::from_be_bytes(self.data[offset + 8..offset + 12].try_into().unwrap()) as usize;
        let body = offset + 12;
        let end = body
            .checked_add(size)
            .filter(|v| *v <= limit)
            .ok_or("SYSTEM_RECORD_LENGTH: Declared record exceeds its parent")?;
        Ok(SystemRecord {
            offset,
            flags: word(offset + 2),
            encoding: word(offset + 4),
            kind: word(offset + 6),
            body_offset: body,
            end,
            body_size: size,
        })
    }
    fn children(&mut self, parent: &SystemRecord) -> Result<Vec<SystemRecord>, String> {
        let mut result = vec![];
        let mut at = parent.body_offset;
        while at < parent.end {
            check(self.cancelled)?;
            let child = self.record(at, parent.end)?;
            let aligned = child.end.next_multiple_of(4);
            require(
                self.data[child.end..aligned.min(parent.end)]
                    .iter()
                    .all(|b| *b == 0),
                "SYSTEM_RECORD_PADDING",
                "Nonzero record padding.",
            )?;
            at = aligned;
            result.push(child);
        }
        Ok(result)
    }
    fn metadata(&mut self, record: &SystemRecord) -> Result<Vec<MetadataEntry>, String> {
        let mut entries = vec![];
        for pair in self.children(record)? {
            let parts = self.children(&pair)?;
            require(
                parts.len() == 2,
                "SYSTEM_METADATA_SHAPE",
                "Metadata pair must have a key and value.",
            )?;
            let key = &parts[0];
            let value = &parts[1];
            let name = std::str::from_utf8(&self.data[key.body_offset..key.end])
                .map_err(|_| "SYSTEM_METADATA_KEY: Invalid UTF-8 key")?;
            let raw = &self.data[value.body_offset..value.end];
            let text = if raw.len() <= 256 {
                std::str::from_utf8(raw).ok().map(str::to_owned)
            } else {
                None
            };
            self.metadata_size = self
                .metadata_size
                .checked_add(name.len())
                .and_then(|n| n.checked_add(raw.len().saturating_mul(2)))
                .and_then(|n| n.checked_add(text.as_ref().map_or(0, String::len)))
                .ok_or("SYSTEM_METADATA_BOUND: Size overflow")?;
            require(
                self.metadata_size <= MAX_METADATA,
                "SYSTEM_METADATA_BOUND",
                "Structured metadata exceeds the native4MiB bound; source was not truncated.",
            )?;
            entries.push(MetadataEntry {
                key: name.into(),
                text,
                raw_body_hex: raw.iter().map(|b| format!("{b:02x}")).collect(),
                value_record: value.clone(),
            });
        }
        Ok(entries)
    }
    fn visit(
        &mut self,
        record: &SystemRecord,
        top: &SystemRecord,
        ancestry: &mut Vec<Vec<MetadataEntry>>,
        depth: usize,
        found: &mut Vec<Candidate>,
        envelopes: &mut Vec<SystemEnvelope>,
    ) -> Result<(), String> {
        check(self.cancelled)?;
        require(
            depth <= 32,
            "SYSTEM_RECORD_BOUND",
            "Record tree exceeds depth32.",
        )?;
        if (record.encoding, record.kind) == (1, 7) && depth == 1 {
            let siblings = self.children(top)?;
            let wrappers = siblings
                .iter()
                .filter(|c| (c.encoding, c.kind) == (1, 7))
                .collect::<Vec<_>>();
            require(
                wrappers.len() == 1,
                "SYSTEM_ENVELOPE_IDENTITY",
                "Expected exactly one wrapper.",
            )?;
            let markers = siblings
                .iter()
                .filter(|c| {
                    (c.encoding, c.kind) == (3, 4)
                        && &self.data[c.body_offset..c.end] == b"MoTeC.M1.System.File:Sign"
                })
                .collect::<Vec<_>>();
            require(
                markers.len() == 1,
                "SYSTEM_ENVELOPE_MARKER",
                "Expected exactly one system signature marker.",
            )?;
            let marker = markers[0];
            require(
                top.flags == 0x14 && record.flags == 0 && marker.flags == 0,
                "SYSTEM_ENVELOPE_FLAGS",
                "Unsupported system-envelope flags.",
            )?;
            let content = self.children(record)?;
            require(
                content.len() == 1,
                "SYSTEM_ENVELOPE_PAYLOAD",
                "Wrapper must contain exactly one record.",
            )?;
            let content = &content[0];
            require(
                (content.encoding, content.kind, content.flags) == (0x100, 4, 0)
                    && content.end == record.end,
                "SYSTEM_ENVELOPE_CONTENT",
                "Wrapper must contain one full-span structural system record.",
            )?;
            envelopes.push(SystemEnvelope {
                wrapper: record.clone(),
                content: content.clone(),
                marker: marker.clone(),
                signature_verified: false,
            });
            ancestry.push(vec![]);
            self.visit(content, top, ancestry, depth + 1, found, envelopes)?;
            ancestry.pop();
            return Ok(());
        }
        if !matches!(record.encoding, 0x100 | 0x200) || record.kind == 9 {
            return Ok(());
        }
        let children = self.children(record)?;
        let mut entries = vec![];
        for child in &children {
            if (child.encoding, child.kind) == (0x100, 9) {
                entries.extend(self.metadata(child)?);
            }
        }
        let names = entries
            .iter()
            .filter(|e| e.key.eq_ignore_ascii_case("name"))
            .cloned()
            .collect::<Vec<_>>();
        if names
            .iter()
            .any(|e| e.text.as_deref() == Some("hardware.xml"))
        {
            require(
                names.len() == 1,
                "SYSTEM_HARDWARE_NAME",
                "Ambiguous hardware filename metadata.",
            )?;
            require(
                (record.encoding, record.kind) == (0x100, 3),
                "SYSTEM_HARDWARE_CONTAINER",
                "Unexpected named-file container.",
            )?;
            let payloads = children
                .iter()
                .filter(|c| (c.encoding, c.kind) != (0x100, 9))
                .collect::<Vec<_>>();
            require(
                payloads.len() == 1,
                "SYSTEM_HARDWARE_PAYLOAD",
                "Expected exactly one hardware payload.",
            )?;
            let mut matched = None;
            for ancestor in ancestry.iter().rev() {
                let local = ancestor
                    .iter()
                    .filter(|e| e.text.as_deref().and_then(version).is_some())
                    .collect::<Vec<_>>();
                if !local.is_empty() {
                    require(
                        ancestor.len() == 1 && local.len() == 1,
                        "SYSTEM_VERSION_IDENTITY",
                        "Ambiguous enclosing version metadata.",
                    )?;
                    matched = Some(local[0].clone());
                    break;
                }
            }
            let version =
                matched.ok_or("SYSTEM_VERSION_IDENTITY: Missing enclosing version declaration")?;
            found.push(Candidate {
                payload: payloads[0].clone(),
                version,
                entries,
                container: record.clone(),
            });
            require(
                found.len() <= 1,
                "SYSTEM_HARDWARE_IDENTITY",
                "Ambiguous hardware.xml declarations.",
            )?;
            return Ok(());
        }
        ancestry.push(names);
        for child in &children {
            if (child.encoding, child.kind) != (0x100, 9) {
                self.visit(child, top, ancestry, depth + 1, found, envelopes)?;
            }
        }
        ancestry.pop();
        Ok(())
    }
}
fn component(raw: &str) -> Option<u32> {
    if (1..=6).contains(&raw.len()) && raw.bytes().all(|b| b.is_ascii_digit()) {
        raw.parse().ok()
    } else {
        None
    }
}
fn version(raw: &str) -> Option<[u32; 4]> {
    let v = raw.split('.').map(component).collect::<Option<Vec<_>>>()?;
    v.try_into().ok()
}
fn tag(node: Node<'_, '_>, name: &str) -> bool {
    node.is_element() && node.tag_name().namespace().is_none() && node.tag_name().name() == name
}
fn attributes(node: Node<'_, '_>) -> BTreeMap<String, String> {
    node.attributes()
        .map(|a| {
            (
                a.namespace()
                    .map_or_else(|| a.name().to_owned(), |ns| format!("{{{ns}}}{}", a.name())),
                a.value().into(),
            )
        })
        .collect()
}
fn exactly_one<'a, 'b>(
    mut nodes: impl Iterator<Item = Node<'a, 'b>>,
    code: &str,
) -> Result<Node<'a, 'b>, String> {
    let n = nodes
        .next()
        .ok_or_else(|| format!("{code}: Missing source declaration"))?;
    require(
        nodes.next().is_none(),
        code,
        "Expected exactly one source declaration.",
    )?;
    Ok(n)
}
fn package_context(tune: &Document<'_>) -> Result<SystemContext, String> {
    let root = tune.root_element();
    require(
        tag(root, "TuneConfig"),
        "SYSTEM_TUNE_ROOT",
        "Expected unqualified TuneConfig.",
    )?;
    let system = exactly_one(
        root.children().filter(|n| tag(*n, "System")),
        "SYSTEM_IDENTITY",
    )?;
    let target = exactly_one(
        system.children().filter(|n| tag(*n, "TargetModel")),
        "SYSTEM_TARGET",
    )?;
    let version = ["VersionMajor", "VersionMinor", "VersionRevision", "Build"]
        .map(|k| system.attribute(k).and_then(component));
    require(
        version.iter().all(Option::is_some),
        "SYSTEM_VERSION",
        "All four version components must be explicit.",
    )?;
    let target_values = [("id", "ID"), ("display", "DisplayID"), ("board", "Board")]
        .into_iter()
        .map(|(key, attr)| {
            target
                .attribute(attr)
                .filter(|s| !s.is_empty())
                .map(|v| (key.into(), v.into()))
        })
        .collect::<Option<BTreeMap<String, String>>>()
        .ok_or("SYSTEM_TARGET: Incomplete package target identity")?;
    Ok(SystemContext {
        version: version.map(Option::unwrap),
        target: target_values,
        system_attributes: attributes(system),
        target_attributes: attributes(target),
    })
}
fn xml_text<'a>(bytes: &'a [u8], maximum: usize, code: &str) -> Result<&'a str, String> {
    require(
        !bytes.is_empty() && bytes.len() <= maximum,
        code,
        "XML exceeds its native size bound.",
    )?;
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    let text = std::str::from_utf8(bytes)
        .map_err(|_| "SYSTEM_XML_ENCODING: Only UTF-8 metadata is supported")?;
    require(
        !text.contains('\0'),
        "SYSTEM_XML_DECLARATION",
        "NUL is not supported in XML.",
    )?;
    for (at, _) in text.match_indices("<!") {
        let word = text[at + 2..].trim_start();
        require(
            !word
                .get(..7)
                .is_some_and(|s| s.eq_ignore_ascii_case("DOCTYPE"))
                && !word
                    .get(..6)
                    .is_some_and(|s| s.eq_ignore_ascii_case("ENTITY")),
            "SYSTEM_XML_DECLARATION",
            "DTD and entity declarations are not allowed.",
        )?;
    }
    Ok(text)
}
fn xml<'a>(text: &'a str, cancelled: &dyn Fn() -> bool) -> Result<Document<'a>, String> {
    xml_bounded(text, 1_000_000, 200_000, cancelled)
}
fn definition_xml<'a>(text: &'a str, cancelled: &dyn Fn() -> bool) -> Result<Document<'a>, String> {
    xml_bounded(text, 2_000_000, 1_000_000, cancelled)
}
fn xml_bounded<'a>(
    text: &'a str,
    node_limit: u32,
    element_limit: usize,
    cancelled: &dyn Fn() -> bool,
) -> Result<Document<'a>, String> {
    check(cancelled)?;
    let options = roxmltree::ParsingOptions {
        allow_dtd: false,
        nodes_limit: node_limit,
        ..Default::default()
    };
    let doc = Document::parse_with_options(text, options)
        .map_err(|e| format!("SYSTEM_XML_MALFORMED: {e}"))?;
    for (index, node) in doc
        .root_element()
        .descendants()
        .filter(Node::is_element)
        .enumerate()
    {
        check(cancelled)?;
        require(
            index < element_limit,
            "SYSTEM_XML_BOUND",
            "XML exceeds its explicit element bound.",
        )?;
        require(
            node.ancestors().filter(Node::is_element).take(98).count() <= 97,
            "SYSTEM_XML_BOUND",
            "XML exceeds depth96.",
        )?;
    }
    Ok(doc)
}
fn xml_path(node: Node<'_, '_>) -> String {
    let name = |n: Node<'_, '_>| {
        n.tag_name().namespace().map_or_else(
            || n.tag_name().name().to_owned(),
            |ns| format!("{{{ns}}}{}", n.tag_name().name()),
        )
    };
    let mut parts = vec![];
    let mut current = Some(node);
    while let Some(n) = current {
        if n.is_element() {
            let index = n
                .prev_siblings()
                .filter(|s| s.is_element() && s.tag_name() == n.tag_name())
                .count();
            parts.push(if n.parent().is_some_and(|p| p.is_root()) {
                name(n)
            } else {
                format!("{}[{index}]", name(n))
            });
        }
        current = n.parent();
    }
    parts.reverse();
    format!("/{}", parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn record(flags: u16, encoding: u16, kind: u16, body: &[u8]) -> Vec<u8> {
        let mut v = b"Mo".to_vec();
        for x in [flags, encoding, kind] {
            v.extend(x.to_be_bytes());
        }
        v.extend((body.len() as u32).to_be_bytes());
        v.extend(body);
        v
    }
    fn children(records: &[Vec<u8>]) -> Vec<u8> {
        let mut v = vec![];
        for r in records {
            v.extend(r);
            v.resize(v.len().next_multiple_of(4), 0);
        }
        v
    }
    fn metadata(name: &str) -> Vec<u8> {
        record(
            0,
            0x100,
            9,
            &children(&[record(
                0,
                0x100,
                10,
                &children(&[record(0, 3, 1, b"Name"), record(0, 3, 1, name.as_bytes())]),
            )]),
        )
    }
    fn definition() -> Vec<u8> {
        record(0,0x201,0x2c,br#"<TuneConfig><System VersionMajor="1" VersionMinor="2" VersionRevision="3" Build="4"><TargetModel ID="ecu" DisplayID="M1" Board="board"/></System><Device><Items/></Device></TuneConfig>"#)
    }
    fn system(envelope: bool) -> Vec<u8> {
        let xml=br#"<hardware major="1" minor="2" release="3"><ecus><ecu id="ecu" display="M1" board="board"/></ecus></hardware>"#;
        system_xml(xml, envelope)
    }
    fn system_xml(xml: &[u8], envelope: bool) -> Vec<u8> {
        let file = record(
            0,
            0x100,
            3,
            &children(&[metadata("hardware.xml"), record(0, 3, 2, xml)]),
        );
        let version = record(0, 0x100, 8, &children(&[metadata("1.2.3.4"), file]));
        let inner = record(0, 0x100, 4, &children(&[version]));
        if envelope {
            record(
                0x14,
                0x100,
                4,
                &children(&[
                    record(0, 1, 7, &inner),
                    record(0, 3, 4, b"MoTeC.M1.System.File:Sign"),
                ]),
            )
        } else {
            inner
        }
    }
    #[test]
    fn observed_system_metadata_binds_exact_package_context_and_retains_source() {
        for envelope in [false, true] {
            let src = system(envelope);
            let def = definition();
            let doc = SystemMetadata::from_bytes_with(&src, &def, &|| false).unwrap();
            assert_eq!(doc.source_bytes(), src);
            assert_eq!(doc.definition_record(), def);
            assert_eq!(doc.provenance().package_context.version, [1, 2, 3, 4]);
            assert_eq!(doc.provenance().target_xml_path, "/hardware/ecus[1]/ecu[1]");
            assert!(!doc.provenance().signature_verified);
            assert_eq!(
                doc.provenance().source_envelopes.len(),
                usize::from(envelope)
            );
            assert_eq!(
                doc.provenance().source_sha256,
                crate::offline_file::hash(&src)
            );
            assert_eq!(
                doc.provenance().xml_sha256,
                crate::offline_file::hash(doc.xml_bytes())
            );
            assert_eq!(
                doc.provenance().version_metadata.text.as_deref(),
                Some("1.2.3.4")
            );
        }
    }
    #[test]
    fn system_records_reject_truncation_nonzero_padding_and_unrecognized_trailing_bytes() {
        let src = system(false);
        let def = definition();
        for end in 0..src.len() {
            assert!(
                SystemMetadata::from_bytes_with(&src[..end], &def, &|| false).is_err(),
                "prefix {end}"
            );
        }
        let doc = SystemMetadata::from_bytes_with(&src, &def, &|| false).unwrap();
        let mut xml_with_padding = doc.xml_bytes().to_vec();
        xml_with_padding.push(b' ');
        let padded = system_xml(&xml_with_padding, false);
        let doc = SystemMetadata::from_bytes_with(&padded, &def, &|| false).unwrap();
        let end = doc.provenance().xml_body_offset + doc.xml_bytes().len();
        assert_ne!(end % 4, 0);
        let mut bad = padded;
        bad[end] = 1;
        assert!(
            SystemMetadata::from_bytes_with(&bad, &def, &|| false)
                .unwrap_err()
                .starts_with("SYSTEM_RECORD_PADDING")
        );
        for suffix in [vec![1], vec![0; 4]] {
            let mut bad = src.clone();
            bad.extend(suffix);
            assert!(
                SystemMetadata::from_bytes_with(&bad, &def, &|| false)
                    .unwrap_err()
                    .starts_with("SYSTEM_ROOT_SPAN")
            );
        }
        let mut bad = src;
        bad[8..12].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(
            SystemMetadata::from_bytes_with(&bad, &def, &|| false)
                .unwrap_err()
                .starts_with("SYSTEM_RECORD_LENGTH")
        );
    }
    #[test]
    fn opaque_blobs_are_not_recursed_and_ambiguous_declarations_are_rejected() {
        let src = system(false);
        let def = definition();
        let opaque = record(0, 0x100, 4, &children(&[record(0, 1, 3, &src)]));
        assert!(
            SystemMetadata::from_bytes_with(&opaque, &def, &|| false)
                .unwrap_err()
                .starts_with("SYSTEM_HARDWARE_IDENTITY")
        );
        let duplicate = record(0, 0x100, 4, &children(&[src.clone(), src]));
        assert!(
            SystemMetadata::from_bytes_with(&duplicate, &def, &|| false)
                .unwrap_err()
                .starts_with("SYSTEM_HARDWARE_IDENTITY")
        );
        let inner = system(false);
        let ambiguous = record(
            0,
            0x100,
            4,
            &children(&[metadata("1.2.3.4"), metadata("other"), inner]),
        );
        // The closest explicit version is still the only version authority.
        assert!(SystemMetadata::from_bytes_with(&ambiguous, &def, &|| false).is_ok());
        let file = record(
            0,
            0x100,
            3,
            &children(&[
                metadata("hardware.xml"),
                metadata("alias"),
                record(0, 3, 2, b"<hardware/>"),
            ]),
        );
        let duplicate_name = record(0, 0x100, 4, &children(&[metadata("1.2.3.4"), file]));
        assert!(
            SystemMetadata::from_bytes_with(&duplicate_name, &def, &|| false)
                .unwrap_err()
                .starts_with("SYSTEM_HARDWARE_NAME")
        );
    }
    #[test]
    fn observed_signature_envelope_is_strict_and_never_verifies_a_signature() {
        let def = definition();
        let inner = system(false);
        for children_value in [
            children(&[record(0, 1, 7, &inner)]),
            children(&[
                record(0, 1, 7, &inner),
                record(0, 1, 7, &inner),
                record(0, 3, 4, b"MoTeC.M1.System.File:Sign"),
            ]),
            children(&[
                record(1, 1, 7, &inner),
                record(0, 3, 4, b"MoTeC.M1.System.File:Sign"),
            ]),
        ] {
            assert!(
                SystemMetadata::from_bytes_with(
                    &record(0x14, 0x100, 4, &children_value),
                    &def,
                    &|| false
                )
                .is_err()
            );
        }
        let mut bad = system(true);
        bad[3] = 0;
        assert!(
            SystemMetadata::from_bytes_with(&bad, &def, &|| false)
                .unwrap_err()
                .starts_with("SYSTEM_ENVELOPE_FLAGS")
        );
        let accepted = SystemMetadata::from_bytes_with(&system(true), &def, &|| false).unwrap();
        assert!(!accepted.provenance().source_envelopes[0].signature_verified);
    }
    #[test]
    fn package_version_target_and_unique_declarations_are_exact() {
        let src = system(false);
        let original = definition();
        let text = std::str::from_utf8(&original[12..]).unwrap();
        for text in [
            text.replace("Build=\"4\"", "Build=\"5\""),
            text.replace("Board=\"board\"", "Board=\"different\""),
            text.replace("</TuneConfig>", "<System/></TuneConfig>"),
            text.replace("VersionMajor=\"1\"", "VersionMajor=\"+1\""),
            text.replace("<TuneConfig>", "<TuneConfig xmlns=\"urn:unsupported\">"),
        ] {
            assert!(
                SystemMetadata::from_bytes_with(
                    &src,
                    &record(0, 0x201, 0x2c, text.as_bytes()),
                    &|| false
                )
                .is_err()
            );
        }
        let xml=br#"<hardware major="1" minor="2" release="3"><ecus><ecu id="ecu" display="M1" board="board"/><ecu id="ecu" display="M1" board="board"/></ecus></hardware>"#;
        assert!(
            SystemMetadata::from_bytes_with(&system_xml(xml, false), &original, &|| false)
                .unwrap_err()
                .starts_with("SYSTEM_TARGET_IDENTITY")
        );
        let padded=br#"<hardware major="01" minor="002" release="000003"><ecus><ecu id="ecu" display="M1" board="board"/></ecus></hardware>"#;
        assert!(
            SystemMetadata::from_bytes_with(&system_xml(padded, false), &original, &|| false)
                .is_ok()
        );
    }
    #[test]
    fn xml_declarations_encoding_depth_and_native_bounds_fail_closed() {
        let def = definition();
        for xml in [
            b"<!DOCTYPE hardware><hardware/>".as_slice(),
            b"<!   ENTITY x 'evil'><hardware/>",
            b"<hardware>\0</hardware>",
            b"\xff<hardware/>",
            b"<hardware xmlns='urn:wrong'/>",
        ] {
            assert!(
                SystemMetadata::from_bytes_with(&system_xml(xml, false), &def, &|| false).is_err()
            );
        }
        let deep = format!(
            "<hardware major=\"1\" minor=\"2\" release=\"3\">{}{}</hardware>",
            "<deep>".repeat(97),
            "</deep>".repeat(97)
        );
        assert!(
            SystemMetadata::from_bytes_with(&system_xml(deep.as_bytes(), false), &def, &|| false)
                .unwrap_err()
                .starts_with("SYSTEM_XML_BOUND")
        );
        assert!(
            SystemMetadata::from_bytes_with(&vec![0; MAX_SOURCE + 1], &def, &|| false)
                .unwrap_err()
                .starts_with("SYSTEM_SOURCE_BOUND")
        );
        let bad = record(
            0,
            0x100,
            4,
            &children(&[record(
                0,
                0x100,
                9,
                &children(&[record(
                    0,
                    0x100,
                    10,
                    &children(&[
                        record(0, 3, 1, b"Name"),
                        record(0, 3, 1, &vec![1; MAX_METADATA / 2]),
                    ]),
                )]),
            )]),
        );
        assert!(
            SystemMetadata::from_bytes_with(&bad, &def, &|| false)
                .unwrap_err()
                .starts_with("SYSTEM_METADATA_BOUND")
        );
    }
    #[test]
    fn cancellation_is_checked_throughout_observed_record_traversal() {
        let src = system(true);
        let def = definition();
        let calls = std::cell::Cell::new(0);
        let error = SystemMetadata::from_bytes_with(&src, &def, &|| {
            calls.set(calls.get() + 1);
            calls.get() >= 20
        })
        .unwrap_err();
        assert!(error.starts_with("SYSTEM_CANCELLED"));
        assert_eq!(calls.get(), 20);
    }
    #[test]
    fn package_definition_nodes_are_not_mistaken_for_hardware_element_budget() {
        let def = definition();
        let xml = std::str::from_utf8(&def[12..]).unwrap().replace(
            "</TuneConfig>",
            &format!("{}</TuneConfig>", "<Ignored/> ".repeat(100_000)),
        );
        let doc = SystemMetadata::from_bytes_with(
            &system(false),
            &record(0, 0x201, 0x2c, xml.as_bytes()),
            &|| false,
        )
        .unwrap();
        assert_eq!(doc.provenance().package_context.version, [1, 2, 3, 4]);
    }
    #[test]
    fn hardware_still_enforces_its_separate_element_budget() {
        let hardware = format!(
            "<hardware major=\"1\" minor=\"2\" release=\"3\">{}</hardware>",
            "<Ignored/> ".repeat(200_000)
        );
        let error = SystemMetadata::from_bytes_with(
            &system_xml(hardware.as_bytes(), false),
            &definition(),
            &|| false,
        )
        .unwrap_err();
        assert!(error.starts_with("SYSTEM_XML_BOUND"), "{error}");
    }
    #[test]
    fn sealed_definition_reuses_validated_original_record_and_never_accepts_a_foreign_version() {
        let raw = definition();
        let definition = SystemDefinition::from_record_with(&raw, &|| false).unwrap();
        assert_eq!(definition.definition_record(), raw);
        assert_eq!(definition.sha256(), crate::offline_file::hash(&raw));
        assert_eq!(definition.context().version, [1, 2, 3, 4]);
        for envelope in [false, true] {
            let doc =
                SystemMetadata::from_definition_with(&system(envelope), &definition, &|| false)
                    .unwrap();
            assert_eq!(
                doc.definition_record().as_ptr(),
                definition.definition_record().as_ptr()
            );
            assert_eq!(
                doc.provenance().package_definition_sha256,
                definition.sha256()
            );
        }
        let mut bad = system(false);
        let at = bad.windows(7).position(|v| v == b"1.2.3.4").unwrap();
        bad[at + 6] = b'5';
        assert!(
            SystemMetadata::from_definition_with(&bad, &definition, &|| false)
                .unwrap_err()
                .starts_with("SYSTEM_VERSION_MISMATCH")
        );
    }
}
