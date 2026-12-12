use super::{PackageAxis, PackageImage, PackageTable, PackageValues, hash};
use crate::{Result, fail};
use roxmltree::{Document, Node};
use std::collections::{HashMap, HashSet};

pub(super) struct Schema<'a> {
    pub document: Document<'a>,
    pub sections: HashMap<u8, usize>,
    pub project: String,
}
fn integer(text: &str) -> Result<usize> {
    if let Some(text) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        usize::from_str_radix(text, 16).map_err(|_| fail("Invalid schema hexadecimal integer"))
    } else {
        text.parse().map_err(|_| fail("Invalid schema integer"))
    }
}
fn attr<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Result<&'a str> {
    node.attribute(name)
        .ok_or_else(|| fail(format!("Missing table schema attribute {name}")))
}
fn child<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    node.children().find(|n| n.has_tag_name(name))
}
pub(super) fn parse_with<'a>(bytes: &'a [u8], cancelled: &dyn Fn() -> bool) -> Result<Schema<'a>> {
    let text = std::str::from_utf8(bytes).map_err(|_| fail("Package TuneConfig must be UTF-8"))?;
    let mut reader = quick_xml::Reader::from_str(text);
    let mut depth = 0usize;
    let mut count = 0usize;
    loop {
        if cancelled() {
            return Err(fail("Package read cancelled"));
        }
        use quick_xml::events::Event;
        match reader
            .read_event()
            .map_err(|e| fail(format!("Invalid TuneConfig XML: {e}")))?
        {
            event @ (Event::Start(_) | Event::Empty(_)) => {
                count += 1;
                if count > 300_000 || depth >= 64 {
                    return Err(fail("TuneConfig XML element/depth limit exceeded"));
                }
                if matches!(event, Event::Start(_)) {
                    depth += 1;
                }
            }
            Event::End(_) => {
                depth = depth.saturating_sub(1);
            }
            Event::DocType(_) => return Err(fail("TuneConfig XML DTD/entities are prohibited")),
            Event::Eof => break,
            _ => {}
        }
    }
    let document =
        Document::parse(text).map_err(|e| fail(format!("Invalid TuneConfig XML: {e}")))?;
    if !document.root_element().has_tag_name("TuneConfig") {
        return Err(fail("Expected TuneConfig schema root"));
    }
    let project = document
        .descendants()
        .find(|n| n.has_tag_name("Project"))
        .and_then(|n| n.attribute("Name"))
        .unwrap_or("Unnamed package")
        .to_string();
    let mut sections = HashMap::new();
    for node in document.descendants().filter(|n| n.has_tag_name("Section")) {
        let base = u8::try_from(integer(attr(node, "Base")?)?)
            .map_err(|_| fail("Section base exceeds byte range"))?;
        let size = integer(attr(node, "Size")?)?;
        if size > super::framing::MAX_BYTES || sections.insert(base, size).is_some() {
            return Err(fail("Ambiguous or oversized schema address space"));
        }
    }
    Ok(Schema {
        document,
        sections,
        project,
    })
}
fn declaration(node: Node<'_, '_>, out: &mut String) {
    if !node.is_element() {
        return;
    }
    out.push('<');
    out.push_str(node.tag_name().name());
    let mut attrs = node
        .attributes()
        .map(|a| (a.name(), a.value()))
        .collect::<Vec<_>>();
    attrs.sort_unstable();
    for (k, v) in attrs {
        out.push(' ');
        out.push_str(k);
        out.push('=');
        out.push_str(&format!("{v:?}"));
    }
    out.push('>');
    for c in node.children() {
        if c.is_element() {
            declaration(c, out);
        } else if c.is_text() && c.text().is_some_and(|v| !v.trim().is_empty()) {
            out.push_str(c.text().unwrap().trim());
        }
    }
    out.push_str("</");
    out.push_str(node.tag_name().name());
    out.push('>');
}
fn declaration_hash(node: Node<'_, '_>) -> String {
    let mut out = String::new();
    declaration(node, &mut out);
    hash(out.as_bytes())
}

// This exact schema and these eight extents were verified through offline native
// save/reopen and 20-byte resource-copy evidence. This is not a generic ABI rule.
fn resource_extent(schema_hash: &str, name: &str, base: u8, offset: usize) -> Option<usize> {
    if schema_hash != "88bbba766c837bdbdfa60572be0208cb952034c9e30cc6665155253188d752f0"
        || base != 0
    {
        return None;
    }
    let expected = match name {
        "Fuel.Cylinder 5.Primary Output Resource" => 0x8698,
        "Fuel.Cylinder 6.Primary Output Resource" => 0x86c0,
        "Ignition.Cylinder 5.Resource.Value" => 0x87d8,
        "Ignition.Cylinder 6.Resource.Value" => 0x87ec,
        "Knock.Cylinder 5.Resource.Value" => 0x8178,
        "Knock.Cylinder 6.Resource.Value" => 0x818c,
        "Boost.Normal Output Resource.Value" => 0x84b8,
        "Coolant.Temperature.Sensor.Resource.Value" => 0x7d90,
        _ => return None,
    };
    (offset == expected).then_some(20)
}

pub(super) fn parameters(
    schema: &Schema<'_>,
    images: &[PackageImage],
    schema_hash: &str,
) -> Result<(Vec<super::PackageParameter>, Vec<String>)> {
    let mut enums = HashMap::new();
    let mut enum_budget = 0usize;
    for e in schema
        .document
        .descendants()
        .filter(|n| n.has_tag_name("Enum"))
    {
        let id = attr(e, "ID")?;
        let items = e
            .children()
            .filter(|n| n.has_tag_name("EnumItem"))
            .map(|n| Ok((attr(n, "Name")?.to_owned(), attr(n, "Value")?.to_owned())))
            .collect::<Result<Vec<_>>>()?;
        let cost = items
            .iter()
            .try_fold(0usize, |total, (name, value)| {
                total.checked_add(name.len() + value.len() + 64)
            })
            .ok_or_else(|| fail("Parameter enum budget overflow"))?;
        enum_budget = enum_budget
            .checked_add(cost)
            .ok_or_else(|| fail("Parameter enum budget overflow"))?;
        if enum_budget > 32 * 1024 * 1024 {
            return Err(fail("Parameter enum annotation budget exceeded"));
        }
        if enums
            .insert(id, (items, declaration_hash(e), cost))
            .is_some()
        {
            return Err(fail("Ambiguous enum declaration"));
        }
    }
    let mut result = Vec::new();
    let mut names = HashSet::new();
    let mut unsupported = 0;
    let mut budget = 0usize;
    // References are aliases, not independently stored parameter declarations.
    for n in schema.document.descendants().filter(|n| {
        n.has_tag_name("BuiltIn.Parameter") || n.has_tag_name("BuiltIn.IOResourceParameter")
    }) {
        let mut parts = n
            .ancestors()
            .filter(|n| n.is_element() && n.tag_name().name().starts_with("BuiltIn."))
            .map(|n| attr(n, "Name"))
            .collect::<Result<Vec<_>>>()?;
        parts.reverse();
        let name = parts.join(".");
        if name.len() > 16384 {
            return Err(fail("Parameter name annotation budget exceeded"));
        }
        if !names.insert(name.clone()) {
            return Err(fail("Duplicate canonical parameter name"));
        }
        let Some(value) = child(n, "Properties").and_then(|p| child(p, "Value")) else {
            unsupported += 1;
            continue;
        };
        let Some(address) = child(value, "Address") else {
            unsupported += 1;
            continue;
        };
        let base = u8::try_from(integer(attr(address, "Base")?)?)
            .map_err(|_| fail("Parameter base exceeds range"))?;
        let offset = integer(attr(address, "Offset")?)?;
        let native_type = value.attribute("Type").unwrap_or("");
        let resource = n.has_tag_name("BuiltIn.IOResourceParameter");
        let width = if resource {
            resource_extent(schema_hash, &name, base, offset)
        } else if matches!(native_type, "f32" | "u32" | "s32" | "s32e7" | "enum") {
            Some(4)
        } else {
            None
        };
        let Some(width) = width else {
            unsupported += 1;
            continue;
        };
        let Some(image) = images.iter().find(|m| m.base == base) else {
            unsupported += 1;
            continue;
        };
        let end = offset
            .checked_add(width)
            .ok_or_else(|| fail("Parameter range overflow"))?;
        let bytes = image
            .bytes
            .get(offset..end)
            .ok_or_else(|| fail("Declared parameter extends outside calibration image"))?
            .to_vec();
        let mut declaration_sha256 = declaration_hash(n);
        let mut enum_items = Vec::new();
        budget = budget
            .checked_add(name.len() + value.attribute("Unit").unwrap_or("").len() + 512)
            .ok_or_else(|| fail("Parameter annotation budget overflow"))?;
        if native_type == "enum" {
            let id = attr(value, "EnumID")?;
            let e = enums
                .get(id)
                .ok_or_else(|| fail("Parameter enum declaration unavailable"))?;
            budget = budget
                .checked_add(e.2)
                .ok_or_else(|| fail("Parameter annotation budget overflow"))?;
            if budget > 32 * 1024 * 1024 {
                return Err(fail("Parameter annotation budget exceeded"));
            }
            declaration_sha256 = hash(format!("{declaration_sha256}:enum:{}", e.1).as_bytes());
            enum_items = e.0.clone();
        }
        if budget > 32 * 1024 * 1024 {
            return Err(fail("Parameter annotation budget exceeded"));
        }
        result.push(super::PackageParameter {
            name, native_type: if resource {"resource-record"} else {native_type}.into(),
            unit: value.attribute("Unit").unwrap_or("").into(), base, offset, bytes,
            declaration_sha256, enum_items,
            evidence: if resource { "Exact GPR M130 schema and researched 20-byte extent; raw assignment only, no pin decoding" }
                else { "Direct schema declaration; big-endian stored bits, not availability or live state" }.into(),
        });
        if result.len() > 50_000 {
            return Err(fail("Parameter annotation budget exceeded"));
        }
    }
    result.sort_by(|a, b| a.name.cmp(&b.name));
    let issues = if unsupported > 0 {
        vec![format!(
            "{unsupported} parameter/resource declarations lack supported stored type, address space or exact resource extent; their bytes remain preserved and visible in raw review."
        )]
    } else {
        Vec::new()
    };
    Ok((result, issues))
}
fn values(
    node: Node<'_, '_>,
    count: usize,
    images: &[PackageImage],
    total: &mut usize,
) -> Result<PackageValues> {
    let value = child(node, "Value").ok_or_else(|| fail("Table part has no Value declaration"))?;
    if value.attribute("Type") != Some("f32") {
        return Err(fail("Unsupported table/axis numeric storage type"));
    }
    let address =
        child(value, "Address").ok_or_else(|| fail("Table numeric value has no address"))?;
    let base = u8::try_from(integer(attr(address, "Base")?)?)
        .map_err(|_| fail("Table address base exceeds range"))?;
    let offset = integer(attr(address, "Offset")?)?;
    *total = total
        .checked_add(count)
        .ok_or_else(|| fail("Table word budget overflow"))?;
    if *total > 250_000 {
        return Err(fail("Total table/axis word budget exceeded"));
    }
    let image = images
        .iter()
        .find(|m| m.base == base)
        .ok_or_else(|| fail("Table address space is unavailable"))?;
    let end = offset
        .checked_add(
            count
                .checked_mul(4)
                .ok_or_else(|| fail("Table range overflow"))?,
        )
        .ok_or_else(|| fail("Table range overflow"))?;
    let bytes = image
        .bytes
        .get(offset..end)
        .ok_or_else(|| fail("Table/axis range outside decoded memory"))?;
    let words = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| u32::from_be_bytes(*b))
        .collect();
    Ok(PackageValues {
        native_type: "f32".into(),
        unit: value.attribute("Unit").unwrap_or("").into(),
        base,
        offset,
        words,
    })
}
pub(super) fn tables(schema: &Schema<'_>, images: &[PackageImage]) -> Result<Vec<PackageTable>> {
    let mut enums = HashMap::new();
    for e in schema
        .document
        .descendants()
        .filter(|n| n.has_tag_name("Enum"))
    {
        let id = attr(e, "ID")?.to_owned();
        let items = e
            .children()
            .filter(|n| n.has_tag_name("EnumItem"))
            .map(|i| Ok((attr(i, "Name")?.into(), attr(i, "Value")?.into())))
            .collect::<Result<Vec<_>>>()?;
        if enums.insert(id, (items, declaration_hash(e))).is_some() {
            return Err(fail("Ambiguous enum declaration"));
        }
    }
    let mut result = Vec::new();
    let mut names = HashSet::new();
    let mut total = 0;
    for n in schema
        .document
        .descendants()
        .filter(|n| n.has_tag_name("BuiltIn.Table"))
    {
        let mut parts = n
            .ancestors()
            .filter(|n| n.is_element() && n.tag_name().name().starts_with("BuiltIn."))
            .map(|n| attr(n, "Name"))
            .collect::<Result<Vec<_>>>()?;
        parts.reverse();
        let name = parts.join(".");
        if !names.insert(name.clone()) {
            return Err(fail("Duplicate canonical table name"));
        }
        let properties =
            child(n, "Properties").ok_or_else(|| fail("Table has no Properties declaration"))?;
        let mut table_declaration = declaration_hash(n);
        let mut capacity = [1usize; 3];
        let mut axes = Vec::new();
        for (i, name) in ["X", "Y", "Z"].into_iter().enumerate() {
            if let Some(a) = child(properties, name) {
                let max_sites = integer(attr(a, "MaxSites")?)?;
                if max_sites == 0 || max_sites > 10000 {
                    return Err(fail("Unsupported table axis capacity"));
                }
                capacity[i] = max_sites;
                let value =
                    child(a, "Value").ok_or_else(|| fail("Axis has no Value declaration"))?;
                let mut axis_declaration = declaration_hash(a);
                let (values, enum_items) = if value.attribute("Type") == Some("f32") {
                    (Some(values(a, max_sites, images, &mut total)?), Vec::new())
                } else if value.attribute("Type") == Some("enum")
                    && child(value, "Address").is_none()
                {
                    let id = attr(value, "EnumID")?;
                    let (items, definition) = enums
                        .get(id)
                        .ok_or_else(|| fail("Axis enum declaration is unavailable"))?;
                    // Resolve the full referenced declaration, including attributes that
                    // are not projected into the visible label/value pairs.
                    axis_declaration =
                        hash(format!("{axis_declaration}:enum:{definition}").as_bytes());
                    table_declaration =
                        hash(format!("{table_declaration}:enum:{name}:{definition}").as_bytes());
                    (None, items.clone())
                } else {
                    return Err(fail("Unsupported numeric or addressed enum axis"));
                };
                axes.push(PackageAxis {
                    name: name.into(),
                    max_sites,
                    values,
                    enum_items,
                    declaration_sha256: axis_declaration,
                });
            }
        }
        if axes.is_empty() {
            return Err(fail("Table has no declared axes"));
        }
        let count = capacity
            .into_iter()
            .try_fold(1usize, |n, v| n.checked_mul(v))
            .ok_or_else(|| fail("Table capacity overflow"))?;
        let body = values(
            child(properties, "Body").ok_or_else(|| fail("Table has no Body declaration"))?,
            count,
            images,
            &mut total,
        )?;
        result.push(PackageTable {
            name,
            capacity,
            body,
            axes,
            declaration_sha256: table_declaration,
            active_shape: None,
        });
    }
    if result.is_empty() {
        return Err(fail("Package has no supported declared tables"));
    }
    Ok(result)
}

#[cfg(test)]
mod resource_scope_tests {
    use super::resource_extent;
    #[test]
    fn researched_extents_require_exact_schema_name_base_and_address() {
        let hash = "88bbba766c837bdbdfa60572be0208cb952034c9e30cc6665155253188d752f0";
        let rows = [
            ("Fuel.Cylinder 5.Primary Output Resource", 0x8698),
            ("Fuel.Cylinder 6.Primary Output Resource", 0x86c0),
            ("Ignition.Cylinder 5.Resource.Value", 0x87d8),
            ("Ignition.Cylinder 6.Resource.Value", 0x87ec),
            ("Knock.Cylinder 5.Resource.Value", 0x8178),
            ("Knock.Cylinder 6.Resource.Value", 0x818c),
            ("Boost.Normal Output Resource.Value", 0x84b8),
            ("Coolant.Temperature.Sensor.Resource.Value", 0x7d90),
        ];
        for (name, offset) in rows {
            assert_eq!(resource_extent(hash, name, 0, offset), Some(20));
            assert_eq!(resource_extent("different-schema", name, 0, offset), None);
            assert_eq!(resource_extent(hash, name, 1, offset), None);
            assert_eq!(resource_extent(hash, name, 0, offset + 4), None);
        }
        assert_eq!(
            resource_extent(hash, "Unresearched.Resource", 0, 0x8698),
            None
        );
    }
}
