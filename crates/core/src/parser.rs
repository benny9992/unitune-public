use super::*;
use quick_xml::{Reader, events::Event};
use roxmltree::Node;
use sha2::{Digest, Sha256};
use std::{collections::HashSet, ops::Range};

#[derive(Debug, Clone, Copy)]
pub(super) enum Encoding {
    Utf8,
    Utf16Le,
    Utf16Be,
}
impl Encoding {
    pub(super) fn encode(self, text: &str) -> Vec<u8> {
        match self {
            Self::Utf8 => text.as_bytes().to_vec(),
            Self::Utf16Le => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
            Self::Utf16Be => text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
        }
    }
    fn length(self, text: &str) -> usize {
        match self {
            Self::Utf8 => text.len(),
            _ => text.encode_utf16().count() * 2,
        }
    }
}
pub(super) fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn decode(bytes: &[u8]) -> Result<(Encoding, usize, String)> {
    if bytes.starts_with(&[0xff, 0xfe, 0, 0]) || bytes.starts_with(&[0, 0, 0xfe, 0xff]) {
        return Err(fail("UTF-32 is unsupported; use UTF-8 or UTF-16"));
    }
    let (encoding, bom) = if bytes.starts_with(&[0xff, 0xfe]) {
        (Encoding::Utf16Le, 2)
    } else if bytes.starts_with(&[0xfe, 0xff]) {
        (Encoding::Utf16Be, 2)
    } else if bytes.starts_with(&[b'<', 0]) {
        (Encoding::Utf16Le, 0)
    } else if bytes.starts_with(&[0, b'<']) {
        (Encoding::Utf16Be, 0)
    } else {
        (
            Encoding::Utf8,
            usize::from(bytes.starts_with(&[0xef, 0xbb, 0xbf])) * 3,
        )
    };
    let data = &bytes[bom..];
    let text = match encoding {
        Encoding::Utf8 => std::str::from_utf8(data)
            .map(str::to_owned)
            .map_err(|e| fail(format!("Invalid UTF-8: {e}")))?,
        _ => {
            if !data.len().is_multiple_of(2) {
                return Err(fail("Invalid odd-length UTF-16"));
            }
            let units: Vec<u16> = data
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| {
                    if matches!(encoding, Encoding::Utf16Le) {
                        u16::from_le_bytes([c[0], c[1]])
                    } else {
                        u16::from_be_bytes([c[0], c[1]])
                    }
                })
                .collect();
            String::from_utf16(&units).map_err(|e| fail(format!("Invalid UTF-16: {e}")))?
        }
    };
    Ok((encoding, bom, text))
}
fn preflight(text: &str, encoding: Encoding) -> Result<()> {
    let mut reader = Reader::from_str(text);
    reader.config_mut().check_comments = true;
    let mut depth = 0usize;
    let mut count = 0usize;
    loop {
        match reader
            .read_event()
            .map_err(|e| fail(format!("Malformed XML: {e}")))?
        {
            event @ (Event::Start(_) | Event::Empty(_)) => {
                count += 1;
                if count > 1_000_000 || depth >= 128 {
                    return Err(fail("XML exceeds the element or nesting limit"));
                }
                // Empty events do not open a nesting level.
                if matches!(event, Event::Start(_)) {
                    depth += 1;
                }
            }
            Event::End(_) => {
                depth = depth.saturating_sub(1);
            }
            Event::DocType(_) => return Err(fail("DTD declarations are prohibited")),
            Event::Decl(decl) => {
                if decl
                    .version()
                    .map_err(|e| fail(format!("Invalid XML declaration: {e}")))?
                    .as_ref()
                    != "1.0"
                {
                    return Err(fail("Only XML version 1.0 is supported"));
                }
                if let Some(label) = decl.encoding() {
                    let label =
                        label.map_err(|e| fail(format!("Invalid encoding declaration: {e}")))?;
                    let label = label.to_ascii_lowercase();
                    let valid = match encoding {
                        Encoding::Utf8 => matches!(label.as_str(), "utf-8" | "utf8"),
                        Encoding::Utf16Le => matches!(label.as_str(), "utf-16" | "utf-16le"),
                        Encoding::Utf16Be => matches!(label.as_str(), "utf-16" | "utf-16be"),
                    };
                    if !valid {
                        return Err(fail(
                            "XML encoding declaration is unsupported or disagrees with original bytes",
                        ));
                    }
                }
            }
            Event::Eof => return Ok(()),
            _ => {}
        }
    }
}
fn named(node: Node<'_, '_>, name: &str) -> bool {
    node.is_element() && node.tag_name().namespace().is_none() && node.tag_name().name() == name
}
fn native_attribute<'a, 'i>(node: &Node<'a, 'i>, name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|a| a.namespace().is_none() && a.name() == name)
        .map(|a| a.value())
}
fn one<'a, 'i>(parent: Node<'a, 'i>, name: &str) -> Result<Option<Node<'a, 'i>>> {
    let mut nodes = parent.children().filter(|n| named(*n, name));
    let node = nodes.next();
    if nodes.next().is_some() {
        return Err(fail(format!("Ambiguous duplicate {name} element")));
    }
    Ok(node)
}
fn coordinates(site: &str) -> Result<[u32; 3]> {
    let pieces: Vec<_> = site.split(',').collect();
    if pieces.len() != 3 {
        return Err(fail(format!("Invalid Cell Site: {site}")));
    }
    let mut xyz = [0; 3];
    for (i, part) in pieces.iter().enumerate() {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return Err(fail(format!("Invalid Cell Site: {site}")));
        }
        xyz[i] = part
            .parse()
            .map_err(|_| fail(format!("Out-of-range Cell Site: {site}")))?;
        if xyz[i] > 1_000_000 {
            return Err(fail(format!("Out-of-range Cell Site: {site}")));
        }
    }
    Ok(xyz)
}
fn trim(text: &str) -> &str {
    text.trim_matches([' ', '\t', '\r', '\n'])
}
fn numeric_span(text: &str, range: Range<usize>) -> Range<usize> {
    let raw = &text[range.clone()];
    let mut quote = None;
    let open = raw
        .bytes()
        .position(|b| {
            if let Some(q) = quote {
                if b == q {
                    quote = None;
                }
                false
            } else if matches!(b, b'\'' | b'"') {
                quote = Some(b);
                false
            } else {
                b == b'>'
            }
        })
        .unwrap()
        + 1;
    let end = if raw[..open].ends_with("/>") {
        open
    } else {
        raw.rfind("</").unwrap_or(open)
    };
    let mut content = &raw[open..end];
    let mut start = range.start + open;
    let trimmed = content.trim_start_matches([' ', '\t', '\r', '\n']);
    start += content.len() - trimmed.len();
    content = trimmed.trim_end_matches([' ', '\t', '\r', '\n']);
    if content.starts_with("<![CDATA[") && content.ends_with("]]>") {
        content = &content[9..content.len() - 3];
        start += 9;
        let trimmed = content.trim_start_matches([' ', '\t', '\r', '\n']);
        start += content.len() - trimmed.len();
        content = trimmed.trim_end_matches([' ', '\t', '\r', '\n']);
    }
    start..start + content.len()
}
fn escape_name(name: &str) -> String {
    let mut out = String::new();
    use std::fmt::Write;
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            write!(&mut out, "%{b:02X}").expect("string write");
        }
    }
    out
}
struct Builder<'t> {
    text: &'t str,
    count: usize,
    names: HashSet<String>,
    items: Vec<CalibrationItem>,
}
impl Builder<'_> {
    fn cells(
        &mut self,
        nodes: Vec<Node<'_, '_>>,
        owner: &str,
        role: &str,
        inherited_metadata: (&str, &str),
        editable: bool,
        require_site: bool,
    ) -> Result<Vec<CalibrationCell>> {
        let (inherited_type, inherited_unit) = inherited_metadata;
        let mut sites = HashSet::new();
        let mut cells = Vec::new();
        for node in nodes {
            self.count += 1;
            if self.count > MAX_CELLS {
                return Err(fail("File exceeds the 250000 cell limit"));
            }
            let site = native_attribute(&node, "Site");
            if site.is_none() && require_site {
                return Err(fail(format!("Cell in {owner} is missing Site coordinates")));
            }
            let xyz = coordinates(site.unwrap_or("0,0,0"))?;
            let site = format!("{},{},{}", xyz[0], xyz[1], xyz[2]);
            if !sites.insert(site.clone()) {
                return Err(fail(format!("Duplicate Site {site} in {owner}/{role}")));
            }
            let span = numeric_span(self.text, node.range());
            let native_type = native_attribute(&node, "Type").unwrap_or(inherited_type);
            let unit = native_attribute(&node, "Unit").unwrap_or(inherited_unit);
            let original = node
                .descendants()
                .filter(|n| n.is_text())
                .filter_map(|n| n.text())
                .collect::<String>();
            let original = trim(&original).to_owned();
            let source_literal_override =
                (self.text[span.clone()] != original).then(|| self.text[span.clone()].to_owned());
            let state = native_attribute(&node, "State");
            let state_allows = crate::unflagged_state(state);
            let container_allows = role == "Parameter"
                || (inherited_type == "f32"
                    && native_type == inherited_type
                    && native_attribute(&node, "Unit").is_none_or(|u| u == inherited_unit));
            let otherwise_editable = editable
                && container_allows
                && native_type == "f32"
                && number::syntax(&self.text[span.clone()])
                && number::parse(&original).is_some();
            let editable = otherwise_editable && state_allows;
            cells.push(CalibrationCell {
                id: format!("{owner}/{role}/{site}"),
                site,
                coordinates: xyz,
                original_text: original,
                source_literal_override,
                state: state.map(str::to_owned),
                native_type: native_type.to_owned(),
                unit: unit.to_owned(),
                editable,
                flag_blocked: otherwise_editable && !state_allows,
                byte_span: span,
            });
        }
        Ok(cells)
    }
    fn visit(&mut self, parent: Node<'_, '_>) -> Result<()> {
        for node in parent.children().filter(|n| n.is_element()) {
            if named(node, "Group") {
                self.visit(node)?;
                continue;
            }
            if !named(node, "Table") && !named(node, "Parameter") {
                continue;
            }
            let name = native_attribute(&node, "Name")
                .filter(|n| !n.trim().is_empty())
                .ok_or_else(|| fail("Every Table and Parameter requires a nonempty Name"))?;
            if !self.names.insert(name.to_owned()) {
                return Err(fail(format!("Duplicate item identity: {name}")));
            }
            let id = format!("item:{}", escape_name(name));
            let mut axes = Vec::new();
            let (
                kind,
                cells,
                native_type,
                unit,
                body_container_present,
                declared_native_type,
                declared_unit,
            ) = if named(node, "Table") {
                let container = one(node, "Body")?
                    .map(|body| one(body, "Cells"))
                    .transpose()?
                    .flatten();
                let native_type = container
                    .and_then(|n| native_attribute(&n, "Type"))
                    .unwrap_or("");
                let unit = container
                    .and_then(|n| native_attribute(&n, "Unit"))
                    .unwrap_or("");
                let cells = self.cells(
                    cell_nodes(container),
                    &id,
                    "Body",
                    (native_type, unit),
                    true,
                    true,
                )?;
                for dimension in ["X", "Y", "Z"] {
                    if let Some(axis) = one(node, dimension)? {
                        let c = one(axis, "Cells")?;
                        let t = c.and_then(|n| native_attribute(&n, "Type")).unwrap_or("");
                        let u = c.and_then(|n| native_attribute(&n, "Unit")).unwrap_or("");
                        axes.push(CalibrationAxis {
                            name: dimension.to_owned(),
                            unit: container_label(c, "Unit"),
                            native_type: container_label(c, "Type"),
                            cells_container_present: c.is_some(),
                            declared_native_type: c
                                .and_then(|node| native_attribute(&node, "Type"))
                                .map(str::to_owned),
                            declared_unit: c
                                .and_then(|node| native_attribute(&node, "Unit"))
                                .map(str::to_owned),
                            cells: self.cells(
                                cell_nodes(c),
                                &id,
                                dimension,
                                (t, u),
                                false,
                                true,
                            )?,
                        });
                    }
                }
                (
                    CalibrationItemKind::Table,
                    cells,
                    container_label(container, "Type"),
                    container_label(container, "Unit"),
                    container.is_some(),
                    container
                        .and_then(|node| native_attribute(&node, "Type"))
                        .map(str::to_owned),
                    container
                        .and_then(|node| native_attribute(&node, "Unit"))
                        .map(str::to_owned),
                )
            } else {
                let nodes = cell_nodes(Some(node));
                let count = nodes.len();
                let t = parameter_label(&nodes, "Type");
                let u = parameter_label(&nodes, "Unit");
                (
                    CalibrationItemKind::Parameter,
                    self.cells(nodes, &id, "Parameter", ("", ""), count == 1, count > 1)?,
                    t,
                    u,
                    false,
                    None,
                    None,
                )
            };
            self.items.push(CalibrationItem {
                id,
                name: name.to_owned(),
                kind,
                unit,
                native_type,
                body_container_present,
                declared_native_type,
                declared_unit,
                cells,
                axes,
            });
        }
        Ok(())
    }
}
fn cell_nodes<'a, 'i>(parent: Option<Node<'a, 'i>>) -> Vec<Node<'a, 'i>> {
    parent
        .into_iter()
        .flat_map(|n| n.children())
        .filter(|n| named(*n, "Cell"))
        .collect()
}
fn container_label(parent: Option<Node<'_, '_>>, attribute: &str) -> String {
    let value = parent
        .and_then(|n| native_attribute(&n, attribute))
        .unwrap_or("");
    if cell_nodes(parent)
        .iter()
        .any(|n| native_attribute(n, attribute).is_some_and(|v| v != value))
    {
        "(metadata differs)".to_owned()
    } else {
        value.to_owned()
    }
}
fn parameter_label(nodes: &[Node<'_, '_>], attribute: &str) -> String {
    let value = nodes
        .first()
        .and_then(|n| native_attribute(n, attribute))
        .unwrap_or("");
    if nodes
        .iter()
        .any(|n| native_attribute(n, attribute).unwrap_or("") != value)
    {
        "(metadata differs)".to_owned()
    } else {
        value.to_owned()
    }
}
pub(super) fn load(bytes: &[u8], source_name: String) -> Result<CalibrationDocument> {
    if bytes.is_empty() || bytes.len() > MAX_FILE_BYTES {
        return Err(fail("Source is empty or exceeds the 32 MiB size limit"));
    }
    let (encoding, bom, text) = decode(bytes)?;
    preflight(&text, encoding)?;
    let xml = roxmltree::Document::parse_with_options(
        &text,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: 2_000_001,
            entity_resolver: None,
        },
    )
    .map_err(|e| fail(format!("Unsupported or malformed XML: {e}")))?;
    if !named(xml.root_element(), "Configuration") {
        return Err(fail(
            "Expected native Configuration XML root with no namespace",
        ));
    }
    let mut builder = Builder {
        text: &text,
        count: 0,
        names: HashSet::new(),
        items: Vec::new(),
    };
    builder.visit(xml.root_element())?;
    let mut cursor = 0;
    let mut byte_cursor = bom;
    let mut cells: Vec<_> = builder
        .items
        .iter_mut()
        .flat_map(|item| {
            item.cells
                .iter_mut()
                .chain(item.axes.iter_mut().flat_map(|a| a.cells.iter_mut()))
        })
        .collect();
    cells.sort_by_key(|c| c.byte_span.start);
    for cell in cells {
        let span = cell.byte_span.clone();
        byte_cursor += encoding.length(&text[cursor..span.start]);
        cursor = span.start;
        cell.byte_span = byte_cursor..byte_cursor + encoding.length(&text[span]);
    }
    let mut lookup = HashMap::new();
    for (i, item) in builder.items.iter().enumerate() {
        for (c, cell) in item.cells.iter().enumerate() {
            lookup.insert(
                cell.id.clone(),
                CellLocation {
                    item: i,
                    axis: None,
                    cell: c,
                },
            );
        }
        for (a, axis) in item.axes.iter().enumerate() {
            for (c, cell) in axis.cells.iter().enumerate() {
                lookup.insert(
                    cell.id.clone(),
                    CellLocation {
                        item: i,
                        axis: Some(a),
                        cell: c,
                    },
                );
            }
        }
    }
    Ok(CalibrationDocument {
        source: bytes.to_vec(),
        source_name,
        source_hash: hash(bytes),
        source_path: None,
        items: builder.items,
        encoding,
        lookup,
    })
}
