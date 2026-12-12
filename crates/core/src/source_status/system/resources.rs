//! Literal fixed-resource declarations. No numeric address or calibration proof.
use super::*;
#[derive(Debug, Clone, Serialize)]
pub struct ResourceIssue {
    pub code: String,
    pub detail: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct ResourceRow {
    pub path: String,
    pub status: String,
    pub issues: Vec<ResourceIssue>,
    pub evidence: serde_json::Value,
    pub calibration_bytes_compared: bool,
}
#[derive(Debug, Clone, Serialize)]
pub struct FixedResourceReview {
    pub status: String,
    pub rows: Vec<ResourceRow>,
    pub issues: Vec<ResourceIssue>,
    pub configuration_sha256: String,
    pub system_sha256: String,
    pub package_definition_sha256: String,
    pub calibration_bytes_compared: bool,
    pub resources: usize,
    pub resolved_resources: usize,
    pub requested_methods: usize,
    pub unique_method_connections: usize,
    pub rows_with_issues: usize,
}
pub(super) fn review(
    system: &SystemMetadata,
    configuration: &[u8],
    cancelled: &dyn Fn() -> bool,
) -> Result<FixedResourceReview, String> {
    use serde_json::json;
    check(cancelled)?;
    let length = u32::from_be_bytes(system.definition[8..12].try_into().unwrap()) as usize;
    let definition = definition_xml(
        xml_text(
            &system.definition[12..12 + length],
            MAX_DEFINITION,
            "RESOURCE_DEFINITION_BOUND",
        )?,
        cancelled,
    )?;
    let configuration_text = xml_text(
        configuration,
        MAX_DEFINITION,
        "RESOURCE_CONFIGURATION_BOUND",
    )?;
    let config = definition_xml(configuration_text, cancelled)?;
    let hardware = xml(
        xml_text(system.xml_bytes(), MAX_XML, "RESOURCE_HARDWARE_BOUND")?,
        cancelled,
    )?;
    let mut report = FixedResourceReview {
        status: "unresolved".into(),
        rows: vec![],
        issues: vec![],
        configuration_sha256: crate::offline_file::hash(configuration),
        system_sha256: system.provenance.source_sha256.clone(),
        package_definition_sha256: system.provenance.package_definition_sha256.clone(),
        calibration_bytes_compared: false,
        resources: 0,
        resolved_resources: 0,
        requested_methods: 0,
        unique_method_connections: 0,
        rows_with_issues: 0,
    };
    let global = (|| -> Result<(), String> {
        require(
            package_context(&definition)? == system.provenance.package_context,
            "SYSTEM_SESSION_MISMATCH",
            "Metadata belongs to a different package context.",
        )?;
        require(
            tag(config.root_element(), "Configuration"),
            "RESOURCE_CONFIG_ROOT",
            "Expected Configuration.",
        )?;
        let device = exactly_one(
            definition
                .root_element()
                .children()
                .filter(|n| tag(*n, "Device")),
            "RESOURCE_ITEMS_ROOT",
        )?;
        let items = exactly_one(
            device.children().filter(|n| tag(*n, "Items")),
            "RESOURCE_ITEMS_ROOT",
        )?;
        let mut declarations = BTreeMap::new();
        collect_items(items, &mut vec![], 0, &mut declarations, cancelled)?;
        let mut parameters: BTreeMap<&str, Vec<Node<'_, '_>>> = BTreeMap::new();
        for n in config.descendants().filter(|n| tag(*n, "Parameter")) {
            check(cancelled)?;
            if let Some(name) = n.attribute("Name") {
                parameters.entry(name).or_default().push(n);
            }
        }
        let target = exactly_one(
            hardware
                .root_element()
                .children()
                .filter(|n| tag(*n, "ecus"))
                .flat_map(|n| n.children().filter(|n| tag(*n, "ecu")))
                .filter(|n| {
                    system
                        .provenance
                        .package_context
                        .target
                        .iter()
                        .all(|(k, v)| n.attribute(k.as_str()) == Some(v.as_str()))
                }),
            "SYSTEM_TARGET_IDENTITY",
        )?;
        let mut row_bytes = 0_usize;
        for (path, definitions) in declarations {
            check(cancelled)?;
            if !definitions
                .iter()
                .any(|n| tag(*n, "BuiltIn.IOResourceConstant"))
            {
                continue;
            }
            require(
                report.rows.len() < 4096,
                "RESOURCE_ROW_BOUND",
                "Fixed-resource review exceeds4096 declarations; no rows were truncated.",
            )?;
            let configs = parameters.get(path.as_str()).cloned().unwrap_or_default();
            let mut row = ResourceRow {
                path,
                status: "unresolved".into(),
                issues: vec![],
                evidence: json!({"schema_declarations":definitions.iter().map(|n|declaration(*n)).collect::<Vec<_>>(),"configuration_declarations":configs.iter().map(|n|declaration(*n)).collect::<Vec<_>>(),"method_bindings":[]}),
                calibration_bytes_compared: false,
            };
            if let Err(error) = resolve_row(
                &mut row,
                &definitions,
                &configs,
                hardware.root_element(),
                target,
                cancelled,
            ) {
                if error.starts_with("SYSTEM_CANCELLED") {
                    return Err(error);
                }
                row.issues.push(issue(error));
            }
            row_bytes = row_bytes
                .saturating_add(serde_json::to_vec(&row).map_err(|e| e.to_string())?.len());
            require(
                row_bytes <= 4 * 1024 * 1024,
                "RESOURCE_RESPONSE_BOUND",
                "Resource evidence exceeds4MiB; no partial review was published.",
            )?;
            report.rows.push(row);
        }
        Ok(())
    })();
    if let Err(error) = global {
        if error.starts_with("SYSTEM_CANCELLED")
            || error.starts_with("RESOURCE_ROW_BOUND")
            || error.starts_with("RESOURCE_RESPONSE_BOUND")
        {
            return Err(error);
        }
        report.issues.push(issue(error));
    }
    report.resources = report.rows.len();
    report.resolved_resources = report
        .rows
        .iter()
        .filter(|r| r.status == "resolved")
        .count();
    report.rows_with_issues = report.rows.iter().filter(|r| !r.issues.is_empty()).count();
    for row in &report.rows {
        report.requested_methods += row.evidence["requested_methods"]
            .as_array()
            .map_or(0, Vec::len);
        report.unique_method_connections +=
            row.evidence["method_bindings"]
                .as_array()
                .map_or(0, |items| {
                    items
                        .iter()
                        .filter(|item| item["matches"].as_array().is_some_and(|a| a.len() == 1))
                        .count()
                });
    }
    report.status = if !report.issues.is_empty() {
        "unresolved"
    } else if report.rows.is_empty() {
        "no_fixed_resources"
    } else if report.resolved_resources == report.resources {
        "resolved"
    } else {
        "unresolved"
    }
    .into();
    require(
        serde_json::to_vec(&report)
            .map_err(|e| e.to_string())?
            .len()
            <= 4 * 1024 * 1024,
        "RESOURCE_RESPONSE_BOUND",
        "Resource evidence exceeds4MiB; no partial review was published.",
    )?;
    check(cancelled)?;
    Ok(report)
}
fn issue(error: String) -> ResourceIssue {
    let code = error
        .split(':')
        .next()
        .unwrap_or("RESOURCE_ERROR")
        .to_owned();
    ResourceIssue {
        code,
        detail: error,
    }
}
fn declaration(node: Node<'_, '_>) -> serde_json::Value {
    let range = node.range();
    serde_json::json!({"xml_path":xml_path(node),"xml_text_byte_offset":range.start,"xml_text_byte_length":range.len(),"source_xml":&node.document().input_text()[range],"attributes":attributes(node)})
}
fn collect_items<'a, 'b>(
    items: Node<'a, 'b>,
    path: &mut Vec<String>,
    depth: usize,
    result: &mut BTreeMap<String, Vec<Node<'a, 'b>>>,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), String> {
    require(
        depth <= 64,
        "RESOURCE_ITEMS_BOUND",
        "Item hierarchy exceeds depth64.",
    )?;
    for node in items.children().filter(Node::is_element) {
        check(cancelled)?;
        let named = node.attribute("Name").filter(|s| !s.is_empty());
        if let Some(name) = named {
            path.push(name.into());
        }
        result.entry(path.join(".")).or_default().push(node);
        let nested = node
            .children()
            .filter(|n| tag(*n, "Items"))
            .collect::<Vec<_>>();
        require(
            nested.len() <= 1,
            "RESOURCE_ITEMS_IDENTITY",
            "Duplicate Items node.",
        )?;
        if let Some(child) = nested.first() {
            collect_items(*child, path, depth + 1, result, cancelled)?;
        }
        if named.is_some() {
            path.pop();
        }
    }
    Ok(())
}
fn direct<'a, 'b>(node: Node<'a, 'b>, name: &str, code: &str) -> Result<Node<'a, 'b>, String> {
    exactly_one(node.children().filter(|n| tag(*n, name)), code)
}
fn one_node<'a, 'b>(nodes: &[Node<'a, 'b>], code: &str) -> Result<Node<'a, 'b>, String> {
    require(
        nodes.len() == 1,
        code,
        "Expected exactly one source declaration.",
    )?;
    Ok(nodes[0])
}
fn resolve_row(
    row: &mut ResourceRow,
    definitions: &[Node<'_, '_>],
    configs: &[Node<'_, '_>],
    hardware: Node<'_, '_>,
    target: Node<'_, '_>,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), String> {
    use serde_json::json;
    let definition = one_node(definitions, "RESOURCE_SCHEMA_IDENTITY")?;
    require(
        tag(definition, "BuiltIn.IOResourceConstant"),
        "RESOURCE_SCHEMA_KIND",
        "Only fixed declarations are supported.",
    )?;
    let properties = direct(definition, "Properties", "RESOURCE_VALUE_IDENTITY")?;
    let value = direct(properties, "Value", "RESOURCE_VALUE_IDENTITY")?;
    row.evidence["value_attributes"] = json!(attributes(value));
    let addresses = value
        .children()
        .filter(|n| tag(*n, "Address"))
        .map(attributes)
        .collect::<Vec<_>>();
    row.evidence["address_declarations"] = json!(addresses);
    require(
        addresses.is_empty(),
        "RESOURCE_ADDRESS_UNSUPPORTED",
        "Address-bearing resources are outside this metadata-only contract.",
    )?;
    let constant = direct(value, "Constant", "RESOURCE_CONSTANT_IDENTITY")?;
    let symbol = constant
        .attribute("Value")
        .filter(|s| !s.is_empty())
        .ok_or("RESOURCE_SYMBOL: Missing literal symbol")?;
    let methods = value
        .children()
        .filter(|n| tag(*n, "IOMethod"))
        .collect::<Vec<_>>();
    let names = methods
        .iter()
        .map(|n| n.attribute("Name"))
        .collect::<Option<Vec<_>>>()
        .ok_or("RESOURCE_METHOD_LIST: Methods must be explicit")?;
    require(
        !names.is_empty()
            && names.iter().all(|n| !n.is_empty())
            && names.iter().collect::<BTreeSet<_>>().len() == names.len(),
        "RESOURCE_METHOD_LIST",
        "Methods must be explicit and unique.",
    )?;
    row.evidence["symbol"] = json!(symbol);
    row.evidence["constant_attributes"] = json!(attributes(constant));
    row.evidence["requested_methods"] = json!(names);
    row.evidence["method_declarations"] =
        json!(methods.iter().copied().map(declaration).collect::<Vec<_>>());
    let parameter = one_node(configs, "RESOURCE_CONFIG_IDENTITY")?;
    let cell = direct(parameter, "Cell", "RESOURCE_CONFIG_CELL")?;
    row.evidence["configuration_cell_attributes"] = json!(attributes(cell));
    row.evidence["configuration_source_text"] = json!(cell.text());
    require(
        cell.attribute("Type") == Some("enum"),
        "RESOURCE_CONFIG_TYPE",
        "Expected a literal named configuration selection.",
    )?;
    let mut matches = vec![];
    for group in target.children().filter(|n| tag(*n, "iogroup")) {
        check(cancelled)?;
        if group.attribute("id") == Some(symbol) {
            matches.push((group, group));
        }
        matches.extend(
            group
                .children()
                .filter(|n| tag(*n, "io") && n.attribute("id") == Some(symbol))
                .map(|n| (n, group)),
        );
    }
    require(
        matches.len() == 1,
        "RESOURCE_SYMBOL_IDENTITY",
        "Resource symbol is missing or ambiguous.",
    )?;
    let (resource, group) = matches[0];
    let mut declaration = json!({"xml_path":xml_path(resource),"kind":resource.tag_name().name(),"attributes":attributes(resource),"group_path":xml_path(group),"group_attributes":attributes(group)});
    let display = if let Some(display) = resource.attribute("display") {
        declaration["name_source"] = json!("resource display");
        Some(display)
    } else if tag(resource, "iogroup") {
        let group_type = group.attribute("io_type").filter(|s| !s.is_empty());
        let kinds = hardware
            .children()
            .filter(|n| tag(*n, "io_types"))
            .flat_map(|n| n.children().filter(|n| tag(*n, "io_type")))
            .filter(|n| group_type.is_some() && n.attribute("id") == group_type)
            .collect::<Vec<_>>();
        let kind = one_node(&kinds, "RESOURCE_TYPE_IDENTITY")?;
        declaration["name_source"] = json!("explicit group io_type display");
        declaration["type_path"] = json!(xml_path(kind));
        declaration["type_attributes"] = json!(attributes(kind));
        kind.attribute("display")
    } else {
        None
    };
    let display = display
        .filter(|s| !s.is_empty())
        .ok_or("RESOURCE_DISPLAY_MISSING: No explicit supported display source")?;
    declaration["display"] = json!(display);
    row.evidence["resource"] = declaration;
    let matches = display == cell.text().unwrap_or("").trim();
    row.evidence["literal_name_matches"] = json!(matches);
    require(
        matches,
        "RESOURCE_DISPLAY_MISMATCH",
        "System display differs from native configuration.",
    )?;
    let mut bindings = vec![];
    for method in names {
        let mut found = vec![];
        for device in target.children().filter(|n| tag(*n, "device")) {
            for group in device.children().filter(|n| tag(*n, "device_iogroup")) {
                for connection in group.children().filter(Node::is_element) {
                    check(cancelled)?;
                    let Some(suffix) =
                        connection
                            .tag_name()
                            .name()
                            .strip_prefix("io_")
                            .filter(|_| {
                                connection.tag_name().namespace().is_none()
                                    && connection.attribute("io") == Some(symbol)
                            })
                    else {
                        continue;
                    };
                    let mode_name = format!("mode_{suffix}");
                    for mode in group
                        .children()
                        .filter(|n| tag(*n, &mode_name) && n.attribute("method") == Some(method))
                    {
                        found.push(json!({"device_type":device.attribute("device_type"),"group_path":xml_path(group),"connection_path":xml_path(connection),"connection_attributes":attributes(connection),"mode_path":xml_path(mode),"mode_attributes":attributes(mode),"index_semantics":"literal hardware index, not a calibration address"}));
                    }
                }
            }
        }
        let unique = found.len() == 1
            && found[0]["device_type"]
                .as_str()
                .is_some_and(|s| !s.is_empty());
        bindings.push(json!({"method":method,"matches":found}));
        row.evidence["method_bindings"] = json!(bindings);
        require(
            unique,
            "RESOURCE_METHOD_IDENTITY",
            "Method connection is missing or ambiguous.",
        )?;
    }
    row.status = "resolved".into();
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    fn record(encoding: u16, kind: u16, body: &[u8]) -> Vec<u8> {
        let mut v = b"Mo\0\0".to_vec();
        v.extend(encoding.to_be_bytes());
        v.extend(kind.to_be_bytes());
        v.extend((body.len() as u32).to_be_bytes());
        v.extend(body);
        v
    }
    fn join(rows: &[Vec<u8>]) -> Vec<u8> {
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
            &join(&[record(
                0x100,
                10,
                &join(&[record(3, 1, b"Name"), record(3, 1, value.as_bytes())]),
            )]),
        )
    }
    fn fixture(value: &str, hardware: &str) -> SystemMetadata {
        fixture_extra(value, hardware, "")
    }
    fn fixture_extra(value: &str, hardware: &str, root_extra: &str) -> SystemMetadata {
        let definition = format!(
            "<TuneConfig><System VersionMajor=\"1\" VersionMinor=\"2\" VersionRevision=\"3\" Build=\"4\"><TargetModel ID=\"ecu\" DisplayID=\"M1\" Board=\"board\"/></System><Device><Items><BuiltIn.IOResourceConstant Name=\"Ignition.Output\"><Properties>{value}</Properties></BuiltIn.IOResourceConstant></Items></Device></TuneConfig>"
        );
        let xml = format!(
            "<hardware major=\"1\" minor=\"2\" release=\"3\"><ecus><ecu id=\"ecu\" display=\"M1\" board=\"board\">{hardware}</ecu></ecus>{root_extra}</hardware>"
        );
        let file = record(
            0x100,
            3,
            &join(&[name("hardware.xml"), record(3, 2, xml.as_bytes())]),
        );
        let version = record(0x100, 8, &join(&[name("1.2.3.4"), file]));
        let src = record(0x100, 4, &join(&[version]));
        SystemMetadata::from_bytes_with(&src, &record(0x201, 0x2c, definition.as_bytes()), &|| {
            false
        })
        .unwrap()
    }
    const VALUE: &str = "<Value Type=\"enum\"><Constant Value=\"ign1\"/><IOMethod Name=\"IgnitionOutput\"/></Value>";
    const HARDWARE: &str = "<iogroup id=\"ignGroup\"><io id=\"ign1\" display=\"Ignition 1\"/></iogroup><device device_type=\"Ignition\"><device_iogroup><io_output io=\"ign1\" index=\"2\"/><mode_output method=\"IgnitionOutput\" mode=\"pushpull\"/></device_iogroup></device>";
    const CFG:&[u8]=b"<Configuration><Parameter Name=\"Ignition.Output\"><Cell Type=\"enum\">Ignition 1</Cell></Parameter></Configuration>";
    #[test]
    fn explicit_fixed_resource_review_preserves_literal_declarations_without_address_authority() {
        let sys = fixture(VALUE, HARDWARE);
        let result = sys.fixed_resources_with(CFG, &|| false).unwrap();
        assert_eq!(result.status, "resolved");
        assert_eq!(result.resources, 1);
        assert_eq!(result.resolved_resources, 1);
        assert_eq!(result.requested_methods, 1);
        assert_eq!(result.unique_method_connections, 1);
        assert!(!result.calibration_bytes_compared);
        assert_eq!(result.configuration_sha256, crate::offline_file::hash(CFG));
        let row = &result.rows[0];
        assert_eq!(row.path, "Ignition.Output");
        assert_eq!(row.evidence["resource"]["display"], "Ignition 1");
        assert_eq!(
            row.evidence["method_bindings"][0]["matches"][0]["connection_attributes"]["index"],
            "2"
        );
        assert_eq!(
            row.evidence["method_bindings"][0]["matches"][0]["index_semantics"],
            "literal hardware index, not a calibration address"
        );
    }
    #[test]
    fn address_names_missing_methods_and_ambiguities_remain_unresolved_evidence() {
        let cases=[
            (VALUE.replace("<Constant","<Address Base=\"0\" Offset=\"0x100\"/><Constant"),HARDWARE.to_owned(),CFG.to_vec(),"RESOURCE_ADDRESS_UNSUPPORTED"),
            (VALUE.to_owned(),HARDWARE.to_owned(),String::from_utf8(CFG.to_vec()).unwrap().replace("Ignition 1</Cell>","Different label</Cell>").into_bytes(),"RESOURCE_DISPLAY_MISMATCH"),
            (VALUE.to_owned(),HARDWARE.replace("method=\"IgnitionOutput\"","method=\"DifferentMethod\""),CFG.to_vec(),"RESOURCE_METHOD_IDENTITY"),
            (VALUE.replace("</Value>","<IOMethod Name=\"IgnitionOutput\"/></Value>"),HARDWARE.to_owned(),CFG.to_vec(),"RESOURCE_METHOD_LIST"),
            (VALUE.to_owned(),HARDWARE.to_owned(),String::from_utf8(CFG.to_vec()).unwrap().replace("Type=\"enum\"","Type=\"f32\"").into_bytes(),"RESOURCE_CONFIG_TYPE"),
            (VALUE.to_owned(),HARDWARE.replace("<io id=\"ign1\" display=\"Ignition 1\"/>","<io id=\"ign1\" display=\"Ignition 1\"/><io id=\"ign1\" display=\"Ignition 1\"/>"),CFG.to_vec(),"RESOURCE_SYMBOL_IDENTITY"),
        ];
        for (value, hardware, cfg, expected) in cases {
            let sys = fixture(&value, &hardware);
            let result = sys.fixed_resources_with(&cfg, &|| false).unwrap();
            assert_eq!(result.status, "unresolved");
            assert_eq!(result.rows[0].issues[0].code, expected);
            assert!(
                !result.rows[0].evidence["schema_declarations"]
                    .as_array()
                    .unwrap()
                    .is_empty()
            );
            assert!(!result.calibration_bytes_compared);
        }
        let sys = fixture(VALUE, HARDWARE);
        let text = std::str::from_utf8(CFG).unwrap();
        let parameter = text
            .strip_prefix("<Configuration>")
            .unwrap()
            .strip_suffix("</Configuration>")
            .unwrap();
        let cfg = format!("<Configuration>{parameter}{parameter}</Configuration>");
        let result = sys.fixed_resources_with(cfg.as_bytes(), &|| false).unwrap();
        assert_eq!(result.rows[0].issues[0].code, "RESOURCE_CONFIG_IDENTITY");
    }
    #[test]
    fn group_display_comes_only_from_explicit_unique_io_type() {
        let hardware = HARDWARE.replace(
            "<iogroup id=\"ignGroup\"><io id=\"ign1\" display=\"Ignition 1\"/></iogroup>",
            "<iogroup id=\"ign1\" io_type=\"ignType\"/>",
        );
        let types = "<io_types><io_type id=\"ignType\" display=\"Ignition 1\"/></io_types>";
        let sys = fixture_extra(VALUE, &hardware, types);
        let report = sys.fixed_resources_with(CFG, &|| false).unwrap();
        assert_eq!(report.status, "resolved");
        assert_eq!(
            report.rows[0].evidence["resource"]["name_source"],
            "explicit group io_type display"
        );
        assert_eq!(
            report.rows[0].evidence["resource"]["type_path"],
            "/hardware/io_types[1]/io_type[1]"
        );
        let sys = fixture_extra(VALUE, &hardware, "");
        let report = sys.fixed_resources_with(CFG, &|| false).unwrap();
        assert_eq!(report.rows[0].issues[0].code, "RESOURCE_TYPE_IDENTITY");
    }
    #[test]
    fn no_resources_and_invalid_configuration_have_distinct_reports() {
        let sys = fixture(VALUE, HARDWARE);
        let definition = std::str::from_utf8(&sys.definition_record()[12..])
            .unwrap()
            .replace("BuiltIn.IOResourceConstant", "BuiltIn.Other");
        let sys = SystemMetadata::from_bytes_with(
            sys.source_bytes(),
            &record(0x201, 0x2c, definition.as_bytes()),
            &|| false,
        )
        .unwrap();
        let review = sys.fixed_resources_with(CFG, &|| false).unwrap();
        assert_eq!(review.status, "no_fixed_resources");
        assert_eq!(review.resources, 0);
        let report = sys
            .fixed_resources_with(b"<WrongConfiguration/>", &|| false)
            .unwrap();
        assert_eq!(report.status, "unresolved");
        assert_eq!(report.issues[0].code, "RESOURCE_CONFIG_ROOT");
        assert!(
            sys.fixed_resources_with(b"<Configuration", &|| false)
                .is_err()
        );
    }
    #[test]
    fn resource_review_cancellation_and_aggregate_budget_never_publish_a_prefix() {
        let sys = fixture(VALUE, HARDWARE);
        assert!(
            sys.fixed_resources_with(CFG, &|| true)
                .unwrap_err()
                .starts_with("SYSTEM_CANCELLED")
        );
        let giant = format!("SYNTHETIC.{}", "x".repeat(2 * 1024 * 1024));
        let definition = std::str::from_utf8(&sys.definition_record()[12..])
            .unwrap()
            .replace("Ignition.Output", &giant);
        let sys = SystemMetadata::from_bytes_with(
            sys.source_bytes(),
            &record(0x201, 0x2c, definition.as_bytes()),
            &|| false,
        )
        .unwrap();
        let cfg = std::str::from_utf8(CFG)
            .unwrap()
            .replace("Ignition.Output", &giant);
        let error = sys
            .fixed_resources_with(cfg.as_bytes(), &|| false)
            .unwrap_err();
        assert!(error.starts_with("RESOURCE_RESPONSE_BOUND"), "{error}");
    }
}
