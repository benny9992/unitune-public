use serde::Serialize;
use std::collections::BTreeMap;
#[derive(Debug, Clone, Serialize)]
pub struct DeclarationIssue {
    pub code: String,
    pub id: String,
    pub detail: String,
    pub definition_byte_offset: Option<usize>,
    pub path_segments: Vec<String>,
}
#[derive(Debug, Clone, Serialize)]
pub struct ChannelDeclaration {
    pub id: String,
    pub unit: Option<String>,
    pub value_type: String,
    pub path_segments: Vec<String>,
    pub definition_sha256: String,
    pub definition_byte_offset: usize,
    pub byte_length: usize,
    pub owner_attributes: BTreeMap<String, String>,
    pub value_attributes: BTreeMap<String, String>,
    pub address_attributes: BTreeMap<String, String>,
}
pub(super) fn issue(
    code: &str,
    id: &str,
    detail: &str,
    offset: Option<usize>,
    path_segments: Vec<String>,
) -> DeclarationIssue {
    DeclarationIssue {
        code: code.into(),
        id: id.into(),
        detail: detail.into(),
        definition_byte_offset: offset,
        path_segments,
    }
}
use roxmltree::{Document, Node};
type CatalogRead = (
    Vec<ChannelDeclaration>,
    Vec<DeclarationIssue>,
    BTreeMap<String, (Option<String>, Option<String>)>,
);
pub(super) fn read(
    definition: &[u8],
    sha256: &str,
    cancelled: &dyn Fn() -> bool,
) -> Result<CatalogRead, String> {
    super::check(cancelled)?;
    let body = definition
        .get(12..)
        .ok_or("STATUS_DEFINITION_RECORD: Missing validated definition record")?;
    let raw = std::str::from_utf8(body)
        .map_err(|_| "STATUS_DEFINITION_ENCODING: Validated definition is not UTF-8")?;
    let bom = usize::from(raw.starts_with('\u{feff}')) * 3;
    let text = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let doc = Document::parse_with_options(
        text,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: 2_000_000,
            ..Default::default()
        },
    )
    .map_err(|e| e.to_string())?;
    let devices = doc
        .root_element()
        .children()
        .filter(|n| tag(*n, "Device"))
        .collect::<Vec<_>>();
    if devices.len() != 1 {
        return Err("STATUS_ITEMS_IDENTITY: Expected one direct package Device.".into());
    }
    let items = devices[0]
        .children()
        .filter(|n| tag(*n, "Items"))
        .collect::<Vec<_>>();
    if items.len() != 1 {
        return Err("STATUS_ITEMS_IDENTITY: Expected one direct package Items root.".into());
    }
    let mut owners = vec![];
    collect(items[0], &mut vec![], 0, 0, &mut owners, cancelled)?;
    let mut table_units = BTreeMap::new();
    let mut table_counts = BTreeMap::new();
    for (path, node) in &owners {
        if tag(*node, "BuiltIn.Table") {
            let id = path.join(".");
            *table_counts.entry(id.clone()).or_insert(0_usize) += 1;
            let props = node
                .children()
                .filter(|n| tag(*n, "Properties"))
                .collect::<Vec<_>>();
            let values = props
                .iter()
                .flat_map(|n| n.children().filter(|n| tag(*n, "Body")))
                .flat_map(|n| n.children().filter(|n| tag(*n, "Value")))
                .collect::<Vec<_>>();
            if props.len() == 1 && values.len() == 1 {
                table_units.insert(
                    id,
                    (
                        values[0].attribute("Unit").map(str::to_owned),
                        values[0].attribute("Type").map(str::to_owned),
                    ),
                );
            }
        }
    }
    table_units.retain(|id, _| table_counts[id] == 1);
    let mut counts = BTreeMap::new();
    for (path, _) in owners.iter().filter(|(_, n)| tag(*n, "BuiltIn.Channel")) {
        *counts.entry(path.join(".")).or_insert(0_usize) += 1;
    }
    let mut published = vec![];
    let mut unresolved = vec![];
    for (path, owner) in owners {
        if !tag(owner, "BuiltIn.Channel") {
            continue;
        }
        super::check(cancelled)?;
        let id = path.join(".");
        let at = 12 + bom + owner.range().start;
        let parsed = (|| -> Result<ChannelDeclaration, (&str, &str)> {
            if path.is_empty()
                || path.iter().any(|s| {
                    s.trim_matches(|c: char| c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}'))
                        .is_empty()
                })
            {
                return Err((
                    "M1_CHANNEL_PATH_UNRESOLVED",
                    "Empty path segments cannot acquire invented names.",
                ));
            }
            if counts[&id] != 1 {
                return Err((
                    "M1_CHANNEL_PATH_AMBIGUOUS",
                    "Multiple source owners share this joined semantic path.",
                ));
            }
            let properties = owner
                .children()
                .filter(|n| tag(*n, "Properties"))
                .collect::<Vec<_>>();
            if properties.len() != 1 {
                return Err((
                    "M1_CHANNEL_PROPERTIES_UNRESOLVED",
                    "Exactly one direct Properties declaration is required.",
                ));
            }
            let values = properties[0]
                .children()
                .filter(|n| tag(*n, "Value"))
                .collect::<Vec<_>>();
            if values.len() != 1 {
                return Err((
                    "M1_CHANNEL_VALUE_UNRESOLVED",
                    "Exactly one direct Value is required; neighboring values are not borrowed.",
                ));
            }
            let value = values[0];
            let kind = value
                .attribute("Type")
                .filter(|s| !s.trim().is_empty())
                .ok_or((
                    "M1_CHANNEL_TYPE_UNRESOLVED",
                    "Missing Type is not replaced with an inferred numeric type.",
                ))?;
            let addresses = value
                .children()
                .filter(|n| tag(*n, "Address"))
                .collect::<Vec<_>>();
            if addresses.len() != 1
                || ["Base", "Offset"]
                    .into_iter()
                    .any(|k| !addresses[0].attribute(k).is_some_and(unsigned))
            {
                return Err((
                    "M1_CHANNEL_ADDRESS_UNRESOLVED",
                    "Exactly one direct Address with unsigned literal Base and Offset is required.",
                ));
            }
            Ok(ChannelDeclaration {
                id: id.clone(),
                unit: value.attribute("Unit").map(str::to_owned),
                value_type: kind.into(),
                path_segments: path.clone(),
                definition_sha256: sha256.into(),
                definition_byte_offset: at,
                byte_length: owner.range().len(),
                owner_attributes: attributes(owner),
                value_attributes: attributes(value),
                address_attributes: attributes(addresses[0]),
            })
        })();
        match parsed {
            Ok(value) => published.push(value),
            Err((code, detail)) => unresolved.push(issue(code, &id, detail, Some(at), path)),
        }
    }
    Ok((published, unresolved, table_units))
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
fn unsigned(value: &str) -> bool {
    if let Some(hex) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit())
    } else {
        !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit())
    }
}
fn collect<'a, 'b>(
    items: Node<'a, 'b>,
    path: &mut Vec<String>,
    depth: usize,
    xml_depth: usize,
    result: &mut Vec<(Vec<String>, Node<'a, 'b>)>,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), String> {
    if depth > 64 || path.len() > 64 {
        return Err("STATUS_ITEMS_BOUND: Package semantic hierarchy exceeds64 levels.".into());
    }
    if xml_depth > 96 {
        return Err("STATUS_ITEMS_BOUND: Package XML hierarchy exceeds96 levels.".into());
    }
    for node in items.children().filter(Node::is_element) {
        super::check(cancelled)?;
        // Value/Validator descendants are retained declaration payloads, not
        // semantic owners. Unknown wrappers otherwise remain traversable.
        if tag(node, "Value") || tag(node, "Validator") {
            continue;
        }
        let name = if node.tag_name().namespace().is_none()
            && node.tag_name().name().starts_with("BuiltIn.")
        {
            node.attribute("Name")
        } else {
            None
        };
        if let Some(name) = name {
            path.push(name.into());
        }
        if tag(node, "BuiltIn.Channel") || tag(node, "BuiltIn.Table") {
            result.push((path.clone(), node));
        }
        let children = node
            .children()
            .filter(|n| tag(*n, "Items"))
            .collect::<Vec<_>>();
        if children.len() > 1 {
            return Err("STATUS_ITEMS_IDENTITY: Duplicate direct Items declaration.".into());
        }
        collect(
            node,
            path,
            depth + usize::from(tag(node, "Items")),
            xml_depth + 1,
            result,
            cancelled,
        )?;
        if name.is_some() {
            path.pop();
        }
    }
    Ok(())
}
