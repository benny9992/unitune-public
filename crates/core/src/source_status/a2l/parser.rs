use super::*;
use std::collections::BTreeSet;
const MAX_RECORD: usize = 32 * 1024 * 1024;
const MAX_CATALOG: usize = 64 * 1024 * 1024;
#[derive(Clone, Copy)]
struct Token<'a> {
    bytes: &'a [u8],
    at: usize,
    end: usize,
    line: usize,
    quoted: bool,
}
struct Block {
    kind: String,
    start: usize,
    end: usize,
    parent: Option<usize>,
    children: Vec<usize>,
}
struct Parser<'a> {
    tokens: Vec<Token<'a>>,
    blocks: Vec<Block>,
    locale: &'a str,
    sha: String,
    cancelled: &'a dyn Fn() -> bool,
    budget: usize,
}
fn fail(code: &str, detail: &str) -> String {
    format!("{code}: {detail}")
}
fn check(cancelled: &dyn Fn() -> bool) -> Result<(), String> {
    if cancelled() {
        Err(fail(
            "A2L_CANCELLED",
            "Declaration catalog cancelled before publication",
        ))
    } else {
        Ok(())
    }
}
pub(super) fn read(
    record: &[u8],
    locale: &str,
    cancelled: &dyn Fn() -> bool,
) -> Result<A2lCatalog, String> {
    check(cancelled)?;
    if !(12..=MAX_RECORD).contains(&record.len())
        || !record.starts_with(b"Mo\0\0\x02\x01\0\x2d")
        || u32::from_be_bytes(record[8..12].try_into().unwrap()) as usize != record.len() - 12
    {
        return Err(fail(
            "A2L_RECORD",
            "Expected one bounded original Mo A2L record with its exact declared length",
        ));
    }
    if locale.is_empty() || locale.len() > 1024 {
        return Err(fail(
            "A2L_LOCALE",
            "Expected bounded literal package locale",
        ));
    }
    let tokens = tokenize(record, cancelled)?;
    let blocks = blocks(&tokens, cancelled)?;
    let mut p = Parser {
        tokens,
        blocks,
        locale,
        sha: crate::offline_file::hash(record),
        cancelled,
        budget: 0,
    };
    let projects = p
        .blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| b.kind == "PROJECT")
        .map(|(i, _)| i)
        .collect::<Vec<_>>();
    let modules = p
        .blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| b.kind == "MODULE")
        .map(|(i, _)| i)
        .collect::<Vec<_>>();
    if projects.len() != 1 || modules.len() != 1 {
        return Err(fail(
            "A2L_CONTAINER_COUNT",
            "Expected exactly one PROJECT and MODULE block",
        ));
    }
    let module = modules[0];
    if p.blocks[module].parent != Some(projects[0]) {
        return Err(fail(
            "A2L_MODULE_PARENT",
            "MODULE must be a direct child of PROJECT",
        ));
    }
    let header = p.header(projects[0], module)?;
    p.charge(&header)?;
    let mut catalog=A2lCatalog{record:Arc::from(record),summary:A2lSummary{contract:"ecuworkbench.m1-a2l-declarations/v1".into(),record_sha256:p.sha.clone(),record_bytes:record.len(),definition_sha256:None,locale:locale.into(),header,measurements:0,calibrations:0,axis_points:0,conversion_methods:0,conversion_tables:0,record_layouts:0,units:0,unresolved_axis_point_references:vec![],opaque_block_kinds:BTreeMap::new(),tuning_authority:false,scope:"Original A2L declarations, exact literals and referenced declaration units only; no conversion execution, memory access, firmware authentication or tune binding. Native caps: 32 MiB record, 2M tokens, 1 MiB token, 500k blocks/depth256, 250k definitions, 256-bit unsigned integers, 64 MiB structured catalog.".into()},measurements:vec![],calibrations:vec![],axis_points:vec![],conversion_methods:vec![],conversion_tables:vec![],record_layouts:vec![],units:vec![],measurement_order:vec![]};
    let mut definitions = 0;
    let mut unique: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for index in 0..p.blocks.len() {
        check(cancelled)?;
        let block = &p.blocks[index];
        if block.start <= p.blocks[module].start || block.end >= p.blocks[module].end {
            continue;
        }
        let kind = block.kind.clone();
        let known = matches!(
            kind.as_str(),
            "MEASUREMENT"
                | "CHARACTERISTIC"
                | "AXIS_PTS"
                | "COMPU_METHOD"
                | "COMPU_TAB"
                | "COMPU_VTAB"
                | "COMPU_VTAB_RANGE"
                | "RECORD_LAYOUT"
                | "UNIT"
        );
        if !known {
            if kind != "AXIS_DESCR" {
                *catalog.summary.opaque_block_kinds.entry(kind).or_default() += 1;
            }
            continue;
        }
        definitions += 1;
        if definitions > 250_000 {
            return Err(fail(
                "A2L_DEFINITION_LIMIT",
                "More than 250000 declarations",
            ));
        }
        let direct = p.direct(index);
        let fields = p.fields(&direct, 1)?;
        let name = p.id(fields[0])?;
        let category = if kind.starts_with("COMPU_") && kind != "COMPU_METHOD" {
            "CONVERSION_TABLE"
        } else {
            &kind
        };
        if !unique.entry(category.into()).or_default().insert(name) {
            return Err(fail(
                "A2L_DUPLICATE_DEFINITION",
                "Duplicate name within a declaration category",
            ));
        }
        match kind.as_str() {
            "MEASUREMENT" => {
                let row = p.measurement(&direct)?;
                p.charge(&row)?;
                catalog.measurements.push(row);
            }
            "CHARACTERISTIC" => {
                let row = p.calibration(index, &direct)?;
                p.charge(&row)?;
                catalog.calibrations.push(row);
            }
            "AXIS_PTS" => {
                let row = p.axis_points(&direct)?;
                p.charge(&row)?;
                catalog.axis_points.push(row);
            }
            "COMPU_METHOD" => {
                let row = p.conversion(&direct)?;
                p.charge(&row)?;
                catalog.conversion_methods.push(row);
            }
            "COMPU_TAB" | "COMPU_VTAB" | "COMPU_VTAB_RANGE" => {
                let row = p.table(&kind, &direct)?;
                p.charge(&row)?;
                catalog.conversion_tables.push(row);
            }
            "RECORD_LAYOUT" => {
                let row = p.layout(&direct)?;
                p.charge(&row)?;
                catalog.record_layouts.push(row);
            }
            "UNIT" => {
                let row = p.unit(&direct)?;
                p.charge(&row)?;
                catalog.units.push(row);
            }
            _ => unreachable!(),
        }
    }
    resolve(&mut catalog, cancelled, &mut p.budget)?;
    catalog.measurement_order = (0..catalog.measurements.len()).collect();
    catalog.measurement_order.sort_unstable_by(|a, b| {
        catalog.measurements[*a]
            .name
            .cmp(&catalog.measurements[*b].name)
    });
    let s = &mut catalog.summary;
    s.measurements = catalog.measurements.len();
    s.calibrations = catalog.calibrations.len();
    s.axis_points = catalog.axis_points.len();
    s.conversion_methods = catalog.conversion_methods.len();
    s.conversion_tables = catalog.conversion_tables.len();
    s.record_layouts = catalog.record_layouts.len();
    s.units = catalog.units.len();
    if serde_json::to_vec(&catalog.summary)
        .map_err(|e| e.to_string())?
        .len()
        > 4 * 1024 * 1024
    {
        return Err(fail(
            "A2L_SUMMARY_LIMIT",
            "Complete declaration summary exceeds 4 MiB",
        ));
    }
    check(cancelled)?;
    Ok(catalog)
}
fn tokenize<'a>(record: &'a [u8], cancelled: &dyn Fn() -> bool) -> Result<Vec<Token<'a>>, String> {
    let mut output = vec![];
    let mut at = 12;
    let mut next_check = at;
    let mut line = 1 + record[..12].iter().filter(|b| **b == b'\n').count();
    while at < record.len() {
        if at >= next_check {
            check(cancelled)?;
            next_check = at + 1024;
        }
        let b = record[at];
        if b <= 0x20 || b > 0x7e {
            line += usize::from(b == b'\n');
            at += 1;
            continue;
        }
        if record[at..].starts_with(b"/*") {
            at += 2;
            let mut closed = false;
            while at < record.len() {
                if at >= next_check {
                    check(cancelled)?;
                    next_check = at + 1024;
                }
                if record[at..].starts_with(b"*/") {
                    at += 2;
                    closed = true;
                    break;
                }
                line += usize::from(record[at] == b'\n');
                at += 1;
            }
            if !closed {
                return Err(fail("A2L_COMMENT", "Unterminated block comment"));
            }
            continue;
        }
        let start = at;
        let start_line = line;
        let quoted = b == b'"';
        let value_start;
        let value_end;
        if quoted {
            at += 1;
            value_start = at;
            loop {
                if at >= record.len() {
                    return Err(fail("A2L_QUOTE", "Unterminated quoted token"));
                }
                if at - value_start > 1024 * 1024 {
                    return Err(fail("A2L_TOKEN_SIZE_LIMIT", "Quoted token exceeds 1 MiB"));
                }
                if at >= next_check {
                    check(cancelled)?;
                    next_check = at + 1024;
                }
                if record[at] == b'"' {
                    value_end = at;
                    at += 1;
                    break;
                }
                if record[at] == b'\\' {
                    if at + 1 >= record.len() {
                        return Err(fail("A2L_QUOTE", "Trailing quoted escape"));
                    }
                    line += usize::from(record[at + 1] == b'\n');
                    at += 2;
                } else {
                    line += usize::from(record[at] == b'\n');
                    at += 1;
                }
            }
        } else {
            value_start = at;
            while at < record.len()
                && record[at] > 0x20
                && record[at] <= 0x7e
                && record[at] != b'"'
                && !record[at..].starts_with(b"/*")
            {
                if at >= next_check {
                    check(cancelled)?;
                    next_check = at + 1024;
                }
                at += 1;
                if at - value_start > 1024 * 1024 {
                    return Err(fail("A2L_TOKEN_SIZE_LIMIT", "Token exceeds 1 MiB"));
                }
            }
            value_end = at;
        }
        output.push(Token {
            bytes: &record[value_start..value_end],
            at: start,
            end: at,
            line: start_line,
            quoted,
        });
        if output.len() > 2_000_000 {
            return Err(fail("A2L_TOKEN_LIMIT", "More than 2M tokens"));
        }
    }
    check(cancelled)?;
    Ok(output)
}
fn identifier(t: Token<'_>) -> Result<String, String> {
    if t.quoted || t.bytes.is_empty() || t.bytes.len() > 1024 || !t.bytes.is_ascii() {
        Err(fail(
            "A2L_IDENTIFIER",
            "Expected nonempty unquoted ASCII identifier of at most 1024 bytes",
        ))
    } else {
        Ok(std::str::from_utf8(t.bytes).unwrap().into())
    }
}
fn blocks(tokens: &[Token<'_>], cancelled: &dyn Fn() -> bool) -> Result<Vec<Block>, String> {
    let mut output: Vec<Block> = vec![];
    let mut stack = vec![];
    let mut index = 0;
    while index < tokens.len() {
        if index.is_multiple_of(1024) {
            check(cancelled)?;
        }
        let token = tokens[index];
        if !token.quoted && token.bytes == b"/begin" {
            let kind = identifier(
                *tokens
                    .get(index + 1)
                    .ok_or("A2L_BLOCK_BEGIN: Missing block kind")?,
            )?;
            let parent = stack.last().copied();
            let id = output.len();
            output.push(Block {
                kind,
                start: index,
                end: usize::MAX,
                parent,
                children: vec![],
            });
            if let Some(parent) = parent {
                output[parent].children.push(id);
            }
            stack.push(id);
            if stack.len() > 256 || output.len() > 500_000 {
                return Err(fail("A2L_BLOCK_LIMIT", "More than 500k blocks or depth256"));
            }
            index += 2;
        } else if !token.quoted && token.bytes == b"/end" {
            let kind = identifier(
                *tokens
                    .get(index + 1)
                    .ok_or("A2L_BLOCK_END: Missing closing block kind")?,
            )?;
            let id = stack
                .pop()
                .ok_or("A2L_BLOCK_UNEXPECTED_END: Closing block has no opener")?;
            if output[id].kind != kind {
                return Err(fail("A2L_BLOCK_MISMATCH", "Closing block kind differs"));
            }
            output[id].end = index;
            index += 2;
        } else {
            index += 1;
        }
    }
    if !stack.is_empty() {
        return Err(fail("A2L_BLOCK_UNCLOSED", "Unclosed declaration block"));
    }
    Ok(output)
}
impl Parser<'_> {
    fn charge(&mut self, value: &impl Serialize) -> Result<(), String> {
        self.budget = self
            .budget
            .saturating_add(serde_json::to_vec(value).map_err(|e| e.to_string())?.len());
        if self.budget > MAX_CATALOG {
            Err(fail(
                "A2L_CATALOG_LIMIT",
                "Complete declaration evidence exceeds 64 MiB; no prefix was published",
            ))
        } else {
            Ok(())
        }
    }
    fn id(&self, index: usize) -> Result<String, String> {
        identifier(self.tokens[index])
    }
    fn source(&self, index: usize) -> A2lSource {
        let t = self.tokens[index];
        A2lSource {
            record_sha256: self.sha.clone(),
            byte_offset: t.at,
            byte_length: t.end - t.at,
            line: t.line,
        }
    }
    fn text(&self, index: usize) -> Result<String, String> {
        text(self.tokens[index], self.locale)
    }
    fn number(&self, index: usize) -> Result<String, String> {
        decimal(self.tokens[index].bytes)
    }
    fn integer(&self, index: usize, positive: bool) -> Result<A2lInteger, String> {
        integer(self.tokens[index].bytes, false, positive)
    }
    fn address(&self, index: usize) -> Result<A2lInteger, String> {
        integer(self.tokens[index].bytes, true, false)
    }
    fn fields<'a>(&self, direct: &'a [usize], count: usize) -> Result<&'a [usize], String> {
        direct.get(..count).ok_or_else(|| {
            fail(
                "A2L_DEFINITION_FIELDS",
                "Declaration mandatory fields are incomplete",
            )
        })
    }
    fn direct(&self, index: usize) -> Vec<usize> {
        let b = &self.blocks[index];
        let mut output = vec![];
        let mut cursor = b.start + 2;
        for child in &b.children {
            let child = &self.blocks[*child];
            output.extend(cursor..child.start);
            cursor = child.end + 2;
        }
        output.extend(cursor..b.end);
        output
    }
    fn attrs(&self, tokens: &[usize]) -> Result<Vec<A2lAttribute>, String> {
        let mut output = vec![];
        let mut at = 0;
        while at < tokens.len() {
            check(self.cancelled)?;
            let start = at;
            let line = self.tokens[tokens[at]].line;
            at += 1;
            while at < tokens.len() && self.tokens[tokens[at]].line == line {
                at += 1;
            }
            output.push(A2lAttribute {
                keyword: self.id(tokens[start])?,
                arguments: tokens[start + 1..at]
                    .iter()
                    .map(|i| self.text(*i))
                    .collect::<Result<_, _>>()?,
                source: self.source(tokens[start]),
            });
        }
        Ok(output)
    }
    fn header(&self, project: usize, module: usize) -> Result<A2lHeader, String> {
        let versions = self
            .tokens
            .iter()
            .enumerate()
            .filter(|(_, t)| !t.quoted && t.bytes == b"ASAP2_VERSION")
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        if versions.len() != 1 {
            return Err(fail(
                "A2L_DUPLICATE_FIELD",
                "Expected one ASAP2_VERSION declaration",
            ));
        }
        let version = versions[0];
        let major = self
            .tokens
            .get(version + 1)
            .ok_or("A2L_VERSION: Missing major version")?;
        let minor = self
            .tokens
            .get(version + 2)
            .ok_or("A2L_VERSION: Missing minor version")?;
        if major.bytes.is_empty()
            || minor.bytes.is_empty()
            || !major
                .bytes
                .iter()
                .chain(minor.bytes)
                .all(u8::is_ascii_digit)
        {
            return Err(fail(
                "A2L_VERSION",
                "Version components must be ASCII unsigned decimal digits",
            ));
        }
        let module_fields = self.direct(module);
        self.fields(&module_fields, 2)?;
        let project_name = self.id(self.blocks[project].start + 2)?;
        let module_name = self.id(module_fields[0])?;
        let mut orders = vec![];
        let mut value = None;
        for (i, t) in self.tokens.iter().enumerate() {
            if !t.quoted && t.bytes == b"BYTE_ORDER" {
                if orders.len() >= 16384 {
                    return Err(fail("A2L_HEADER_LIMIT", "Too many byte-order declarations"));
                }
                let next = self
                    .tokens
                    .get(i + 1)
                    .ok_or("A2L_FIELD_MISSING: BYTE_ORDER has no value")?;
                let order = identifier(*next)?;
                if value.as_ref().is_some_and(|v| v != &order) {
                    return Err(fail(
                        "A2L_BYTE_ORDER_CONFLICT",
                        "Conflicting BYTE_ORDER declarations",
                    ));
                }
                value = Some(order);
                orders.push(self.source(i));
            }
        }
        Ok(A2lHeader {
            version_major: std::str::from_utf8(major.bytes).unwrap().into(),
            version_minor: std::str::from_utf8(minor.bytes).unwrap().into(),
            project_identifier: project_name,
            module_identifier: module_name,
            byte_order: value.ok_or("A2L_FIELD_MISSING: No BYTE_ORDER declaration")?,
            byte_order_declarations: orders,
            source: self.source(version),
        })
    }
    fn layout(&self, d: &[usize]) -> Result<RecordLayout, String> {
        let f = self.fields(d, 1)?;
        let fields = self.attrs(&d[1..])?;
        let mut function = None;
        let mut axes = vec![];
        for field in &fields {
            if field.keyword == "FNC_VALUES" {
                if function.is_some() {
                    return Err(fail(
                        "A2L_RECORD_LAYOUT_DUPLICATE",
                        "Multiple FNC_VALUES declarations",
                    ));
                }
                function =
                    Some(data_type(field.arguments.get(1).ok_or(
                        "A2L_RECORD_LAYOUT_FIELD: Missing FNC_VALUES type",
                    )?)?);
            }
            if let Some(axis) = field.keyword.strip_prefix("AXIS_PTS_") {
                axes.push(AxisStorage {
                    axis: axis.into(),
                    data_type: data_type(
                        field
                            .arguments
                            .get(1)
                            .ok_or("A2L_RECORD_LAYOUT_FIELD: Missing axis storage type")?,
                    )?,
                    source: field.source.clone(),
                });
            }
        }
        Ok(RecordLayout {
            name: self.id(f[0])?,
            function_value_data_type: function,
            axis_storage: axes,
            fields,
            source: self.source(f[0]),
        })
    }
    fn conversion(&self, d: &[usize]) -> Result<ConversionMethod, String> {
        let f = self.fields(d, 5)?;
        let kind = self.id(f[2])?;
        if ![
            "IDENTICAL",
            "FORM",
            "LINEAR",
            "RAT_FUNC",
            "TAB_INTP",
            "TAB_NOINTP",
            "TAB_VERB",
        ]
        .contains(&kind.as_str())
        {
            return Err(fail(
                "A2L_CONVERSION_TYPE",
                "Unsupported conversion declaration type",
            ));
        }
        let attrs = self.attrs(&d[5..])?;
        let unit = self.text(f[4])?;
        Ok(ConversionMethod {
            name: self.id(f[0])?,
            description: self.text(f[1])?,
            conversion_type: kind,
            format: self.text(f[3])?,
            unit: (!unit.is_empty()).then_some(unit),
            table_reference: single(&attrs, "COMPU_TAB_REF")?,
            attributes: attrs,
            source: self.source(f[0]),
        })
    }
    fn table(&self, kind: &str, d: &[usize]) -> Result<ConversionTable, String> {
        let f = self.fields(d, 4)?;
        let count = self.integer(f[3], false)?;
        let count_value = count.decimal.parse::<usize>().map_err(|_| {
            fail(
                "A2L_CONVERSION_TABLE_COUNT",
                "Pair count exceeds available token storage",
            )
        })?;
        let width = if kind == "COMPU_VTAB_RANGE" { 3 } else { 2 };
        let size = count_value
            .checked_mul(width)
            .filter(|n| *n <= d.len() - 4)
            .ok_or("A2L_CONVERSION_TABLE_COUNT: Incomplete conversion table payload")?;
        let mut payload = vec![];
        for row in d[4..4 + size].chunks_exact(width) {
            check(self.cancelled)?;
            let mut values = vec![];
            for (i, t) in row.iter().enumerate() {
                values.push(if kind == "COMPU_TAB" || i < width - 1 {
                    self.number(*t)?
                } else {
                    self.text(*t)?
                });
            }
            payload.push(values);
        }
        Ok(ConversionTable {
            name: self.id(f[0])?,
            description: self.text(f[1])?,
            table_kind: kind.into(),
            conversion_type: self.id(f[2])?,
            declared_pair_count: count,
            payload,
            attributes: self.attrs(&d[4 + size..])?,
            source: self.source(f[0]),
        })
    }
    fn unit(&self, d: &[usize]) -> Result<Unit, String> {
        let f = self.fields(d, 4)?;
        let attrs = self.attrs(&d[4..])?;
        Ok(Unit {
            name: self.id(f[0])?,
            description: self.text(f[1])?,
            display: self.text(f[2])?,
            unit_type: self.id(f[3])?,
            reference_unit: single(&attrs, "REF_UNIT")?,
            attributes: attrs,
            source: self.source(f[0]),
        })
    }
    fn measurement(&self, d: &[usize]) -> Result<Measurement, String> {
        let f = self.fields(d, 8)?;
        let attrs = self.attrs(&d[8..])?;
        let address = single(&attrs, "ECU_ADDRESS")?
            .map(|a| integer(a.as_bytes(), true, false))
            .transpose()?;
        Ok(Measurement {
            name: self.id(f[0])?,
            description: self.text(f[1])?,
            data_type: data_type(&self.id(f[2])?)?,
            conversion_method: conversion(self.id(f[3])?),
            unit: None,
            resolution: self.number(f[4])?,
            accuracy: self.number(f[5])?,
            lower_limit: self.number(f[6])?,
            upper_limit: self.number(f[7])?,
            ecu_address: address,
            attributes: attrs,
            source: self.source(f[0]),
        })
    }
    fn axis_points(&self, d: &[usize]) -> Result<AxisPoints, String> {
        let f = self.fields(d, 10)?;
        Ok(AxisPoints {
            name: self.id(f[0])?,
            description: self.text(f[1])?,
            address: self.address(f[2])?,
            input_quantity: input(self.id(f[3])?),
            record_layout: self.id(f[4])?,
            stored_data_type: None,
            max_difference: self.number(f[5])?,
            conversion_method: conversion(self.id(f[6])?),
            unit: None,
            max_axis_points: self.integer(f[7], true)?,
            lower_limit: self.number(f[8])?,
            upper_limit: self.number(f[9])?,
            attributes: self.attrs(&d[10..])?,
            source: self.source(f[0]),
        })
    }
    fn axis(&self, index: usize) -> Result<AxisDescriptor, String> {
        let d = self.direct(index);
        let f = self.fields(&d, 6)?;
        let kind = self.id(f[0])?;
        if !["CURVE_AXIS", "COM_AXIS", "RES_AXIS", "FIX_AXIS"].contains(&kind.as_str()) {
            return Err(fail("A2L_AXIS_TYPE", "Unsupported axis declaration type"));
        }
        let attrs = self.attrs(&d[6..])?;
        let reference = single(&attrs, "AXIS_PTS_REF")?;
        Ok(AxisDescriptor {
            axis_type: kind,
            input_quantity: input(self.id(f[1])?),
            conversion_method: conversion(self.id(f[2])?),
            unit: None,
            max_axis_points: self.integer(f[3], true)?,
            lower_limit: self.number(f[4])?,
            upper_limit: self.number(f[5])?,
            axis_points_reference_status: if reference.is_some() {
                "unresolved_in_a2l"
            } else {
                "absent"
            }
            .into(),
            axis_points_reference: reference,
            attributes: attrs,
            source: self.source(f[0]),
        })
    }
    fn calibration(&self, index: usize, d: &[usize]) -> Result<Calibration, String> {
        let f = self.fields(d, 9)?;
        let kind = self.id(f[2])?;
        if ![
            "VALUE", "VAL_BLK", "ASCII", "CURVE", "MAP", "CUBOID", "CUBE_4", "CUBE_5",
        ]
        .contains(&kind.as_str())
        {
            return Err(fail(
                "A2L_CHARACTERISTIC_TYPE",
                "Unsupported characteristic declaration type",
            ));
        }
        let attrs = self.attrs(&d[9..])?;
        let matrix = single_attribute(&attrs, "MATRIX_DIM")?
            .map(|a| {
                if a.arguments.is_empty() {
                    return Err(fail("A2L_DIMENSION_COUNT", "MATRIX_DIM is empty"));
                }
                a.arguments
                    .iter()
                    .map(|v| integer(v.as_bytes(), false, true))
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?
            .unwrap_or_default();
        let mut axes = vec![];
        let mut extensions = vec![];
        for child in &self.blocks[index].children {
            if self.blocks[*child].kind == "AXIS_DESCR" {
                if axes.len() >= 5 {
                    return Err(fail("A2L_AXIS_COUNT", "More than five explicit axes"));
                }
                axes.push(self.axis(*child)?);
            } else {
                extensions.push(self.blocks[*child].kind.clone());
            }
        }
        Ok(Calibration {
            name: self.id(f[0])?,
            description: self.text(f[1])?,
            characteristic_type: kind,
            address: self.address(f[3])?,
            record_layout: self.id(f[4])?,
            stored_data_type: None,
            max_difference: self.number(f[5])?,
            conversion_method: conversion(self.id(f[6])?),
            unit: None,
            lower_limit: self.number(f[7])?,
            upper_limit: self.number(f[8])?,
            matrix_dimensions: matrix,
            axes,
            attributes: attrs,
            nested_extension_kinds: extensions,
            source: self.source(f[0]),
        })
    }
}
fn data_type(value: &str) -> Result<String, String> {
    if [
        "UBYTE",
        "SBYTE",
        "UWORD",
        "SWORD",
        "ULONG",
        "SLONG",
        "A_UINT64",
        "A_INT64",
        "FLOAT16_IEEE",
        "FLOAT32_IEEE",
        "FLOAT64_IEEE",
    ]
    .contains(&value)
    {
        Ok(value.into())
    } else {
        Err(fail("A2L_DATA_TYPE", "Unsupported declared storage type"))
    }
}
fn input(value: String) -> Option<String> {
    (value != "NO_INPUT_QUANTITY").then_some(value)
}
fn conversion(value: String) -> Option<String> {
    (!["NO_COMPU_METHOD", "NO_FORMULA"].contains(&value.as_str())).then_some(value)
}
fn single_attribute<'a>(
    attrs: &'a [A2lAttribute],
    key: &str,
) -> Result<Option<&'a A2lAttribute>, String> {
    let mut matches = attrs.iter().filter(|a| a.keyword == key);
    let first = matches.next();
    if matches.next().is_some() {
        Err(fail(
            "A2L_ATTRIBUTE_DUPLICATE",
            "Duplicate singleton declaration attribute",
        ))
    } else {
        Ok(first)
    }
}
fn single(attrs: &[A2lAttribute], key: &str) -> Result<Option<String>, String> {
    single_attribute(attrs, key)?
        .map(|a| {
            if a.arguments.len() != 1 {
                Err(fail(
                    "A2L_ATTRIBUTE_ARGUMENTS",
                    "Singleton attribute needs exactly one argument",
                ))
            } else {
                Ok(a.arguments[0].clone())
            }
        })
        .transpose()
}
fn text(token: Token<'_>, locale: &str) -> Result<String, String> {
    let mut bytes = vec![];
    let mut index = 0;
    while index < token.bytes.len() {
        if token.quoted
            && token.bytes[index] == b'\\'
            && index + 1 < token.bytes.len()
            && b"\\\"".contains(&token.bytes[index + 1])
        {
            index += 1;
        }
        bytes.push(token.bytes[index]);
        index += 1;
    }
    if bytes.is_ascii() {
        return Ok(String::from_utf8(bytes).unwrap());
    }
    if !locale.to_ascii_lowercase().ends_with("1252") {
        return Err(fail(
            "A2L_ENCODING",
            "Non-ASCII text requires the literal package CP1252 locale",
        ));
    }
    let mut output = String::new();
    for b in bytes {
        let cp = match b {
            0x80 => 0x20ac,
            0x82 => 0x201a,
            0x83 => 0x192,
            0x84 => 0x201e,
            0x85 => 0x2026,
            0x86 => 0x2020,
            0x87 => 0x2021,
            0x88 => 0x2c6,
            0x89 => 0x2030,
            0x8a => 0x160,
            0x8b => 0x2039,
            0x8c => 0x152,
            0x8e => 0x17d,
            0x91 => 0x2018,
            0x92 => 0x2019,
            0x93 => 0x201c,
            0x94 => 0x201d,
            0x95 => 0x2022,
            0x96 => 0x2013,
            0x97 => 0x2014,
            0x98 => 0x2dc,
            0x99 => 0x2122,
            0x9a => 0x161,
            0x9b => 0x203a,
            0x9c => 0x153,
            0x9e => 0x17e,
            0x9f => 0x178,
            0x81 | 0x8d | 0x8f | 0x90 | 0x9d => {
                return Err(fail("A2L_ENCODING", "Undefined CP1252 byte"));
            }
            _ => u32::from(b),
        };
        output.push(char::from_u32(cp).unwrap());
    }
    Ok(output)
}
fn decimal(bytes: &[u8]) -> Result<String, String> {
    let literal = std::str::from_utf8(bytes)
        .map_err(|_| fail("A2L_NUMBER", "Numeric literal is not ASCII"))?;
    if !literal.is_ascii() {
        return Err(fail("A2L_NUMBER", "Numeric literal is not ASCII"));
    }
    let clean = literal.replace('_', "");
    let mut s = clean.trim();
    if s.starts_with(['+', '-']) {
        s = &s[1..];
    }
    let mut parts = s.split(['e', 'E']);
    let main = parts.next().unwrap_or("");
    let exponent = parts.next();
    if parts.next().is_some() {
        return Err(fail("A2L_NUMBER", "Invalid finite decimal literal"));
    }
    let mut digits = 0;
    let mut dots = 0;
    for b in main.bytes() {
        if b.is_ascii_digit() {
            digits += 1;
        } else if b == b'.' {
            dots += 1;
        } else {
            return Err(fail("A2L_NUMBER", "Invalid finite decimal literal"));
        }
    }
    if digits == 0 || dots > 1 {
        return Err(fail("A2L_NUMBER", "Expected finite decimal literal"));
    }
    if let Some(e) = exponent {
        let e = e.strip_prefix(['+', '-']).unwrap_or(e);
        if e.is_empty()
            || !e.bytes().all(|b| b.is_ascii_digit())
            || e.parse::<u64>().ok().is_none_or(|v| v > i64::MAX as u64)
        {
            return Err(fail(
                "A2L_NUMBER",
                "Decimal exponent exceeds native finite literal bounds",
            ));
        }
    }
    Ok(literal.into())
}
fn integer(bytes: &[u8], address: bool, positive: bool) -> Result<A2lInteger, String> {
    let literal = std::str::from_utf8(bytes)
        .map_err(|_| fail("A2L_INTEGER", "Integer literal must be ASCII"))?;
    let mut raw = literal.trim();
    let radix = if address && raw.to_ascii_lowercase().starts_with("0x") {
        raw = &raw[2..];
        16_u32
    } else {
        10
    };
    let negative = radix == 10 && raw.starts_with('-');
    if radix == 10 && (raw.starts_with('+') || negative) {
        raw = &raw[1..];
    }
    if radix == 16 {
        raw = raw.strip_prefix('_').unwrap_or(raw);
    }
    if raw.is_empty() || raw.starts_with('_') || raw.ends_with('_') || raw.contains("__") {
        return Err(fail("A2L_INTEGER", "Unsupported unsigned integer literal"));
    }
    let mut words = [0_u64; 4];
    for b in raw.bytes() {
        if b == b'_' {
            continue;
        }
        let digit = match b {
            b'0'..=b'9' => u32::from(b - b'0'),
            b'a'..=b'f' => u32::from(b - b'a') + 10,
            b'A'..=b'F' => u32::from(b - b'A') + 10,
            _ => radix,
        };
        if digit >= radix {
            return Err(fail("A2L_INTEGER", "Unsupported unsigned integer literal"));
        }
        let mut carry = u128::from(digit);
        for word in &mut words {
            let value = u128::from(*word) * u128::from(radix) + carry;
            *word = value as u64;
            carry = value >> 64;
        }
        if carry != 0 {
            return Err(fail(
                "A2L_INTEGER_LIMIT",
                "Unsigned integer exceeds explicit 256-bit native bound",
            ));
        }
    }
    let zero = words.iter().all(|w| *w == 0);
    if negative && !zero || positive && zero {
        return Err(fail(
            "A2L_INTEGER",
            "Expected unsigned, or positive where required, integer",
        ));
    }
    let mut digits = vec![];
    while words.iter().any(|w| *w != 0) {
        let mut remainder = 0_u128;
        for word in words.iter_mut().rev() {
            let value = (remainder << 64) | u128::from(*word);
            *word = (value / 10) as u64;
            remainder = value % 10;
        }
        digits.push(b'0' + remainder as u8);
    }
    if digits.is_empty() {
        digits.push(b'0');
    }
    digits.reverse();
    Ok(A2lInteger {
        literal: literal.into(),
        decimal: String::from_utf8(digits).unwrap(),
    })
}
fn reference<'a, T>(
    value: Option<&str>,
    index: &BTreeMap<&str, &'a T>,
) -> Result<Option<&'a T>, String> {
    value
        .map(|v| {
            index.get(v).copied().ok_or_else(|| {
                fail(
                    "A2L_REFERENCE_MISSING",
                    "A referenced declaration is absent",
                )
            })
        })
        .transpose()
}
fn resolved_unit(
    value: Option<&str>,
    methods: &BTreeMap<&str, &ConversionMethod>,
    budget: &mut usize,
) -> Result<Option<String>, String> {
    let unit = reference(value, methods)?.and_then(|m| m.unit.as_ref());
    *budget = budget.saturating_add(serde_json::to_vec(&unit).map_err(|e| e.to_string())?.len());
    if *budget > MAX_CATALOG {
        return Err(fail(
            "A2L_CATALOG_LIMIT",
            "Resolved declaration units exceed aggregate 64 MiB before cloning",
        ));
    }
    Ok(unit.cloned())
}
fn resolve(
    c: &mut A2lCatalog,
    cancelled: &dyn Fn() -> bool,
    budget: &mut usize,
) -> Result<(), String> {
    let tables = c
        .conversion_tables
        .iter()
        .map(|v| (v.name.as_str(), v))
        .collect();
    let methods = c
        .conversion_methods
        .iter()
        .map(|v| (v.name.as_str(), v))
        .collect::<BTreeMap<_, _>>();
    let layouts = c
        .record_layouts
        .iter()
        .map(|v| (v.name.as_str(), v))
        .collect::<BTreeMap<_, _>>();
    let units = c.units.iter().map(|v| (v.name.as_str(), v)).collect();
    for method in &c.conversion_methods {
        check(cancelled)?;
        reference(method.table_reference.as_deref(), &tables)?;
    }
    for unit in &c.units {
        reference(unit.reference_unit.as_deref(), &units)?;
    }
    for measurement in &mut c.measurements {
        check(cancelled)?;
        measurement.unit =
            resolved_unit(measurement.conversion_method.as_deref(), &methods, budget)?;
    }
    let measurements = c
        .measurements
        .iter()
        .map(|v| (v.name.as_str(), v))
        .collect();
    for axis in &mut c.axis_points {
        check(cancelled)?;
        let layout = reference(Some(&axis.record_layout), &layouts)?.unwrap();
        reference(axis.input_quantity.as_deref(), &measurements)?;
        axis.unit = resolved_unit(axis.conversion_method.as_deref(), &methods, budget)?;
        axis.stored_data_type = layout
            .axis_storage
            .first()
            .map(|a| a.data_type.clone())
            .or_else(|| layout.function_value_data_type.clone());
        if axis.stored_data_type.is_none() {
            return Err(fail(
                "A2L_STORAGE_TYPE_MISSING",
                "Axis points storage type is not declared",
            ));
        }
    }
    let axes = c
        .axis_points
        .iter()
        .map(|v| (v.name.as_str(), v))
        .collect::<BTreeMap<_, _>>();
    let mut unresolved = BTreeSet::new();
    for calibration in &mut c.calibrations {
        check(cancelled)?;
        if calibration.record_layout != "NO_RECORD_LAYOUT" {
            let layout = reference(Some(&calibration.record_layout), &layouts)?.unwrap();
            calibration.stored_data_type =
                Some(layout.function_value_data_type.clone().ok_or(
                    "A2L_STORAGE_TYPE_MISSING: Characteristic layout has no FNC_VALUES type",
                )?);
        }
        calibration.unit =
            resolved_unit(calibration.conversion_method.as_deref(), &methods, budget)?;
        for axis in &mut calibration.axes {
            reference(axis.input_quantity.as_deref(), &measurements)?;
            axis.unit = resolved_unit(axis.conversion_method.as_deref(), &methods, budget)?;
            axis.axis_points_reference_status = match axis.axis_points_reference.as_deref() {
                None => "absent",
                Some(name) if axes.contains_key(name) => "resolved_a2l",
                Some(name) => {
                    unresolved.insert(name.to_owned());
                    "unresolved_in_a2l"
                }
            }
            .into();
        }
    }
    c.summary.unresolved_axis_point_references = unresolved.into_iter().collect();
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancellation_is_not_skipped_by_escaped_tokens_crossing_every_byte_checkpoint() {
        let mut body = vec![b'"'];
        body.extend(b"\\a".repeat(600000));
        body.push(b'"');
        let record = crate::source_status::inputs::fixture::record(0x201, 0x2d, &body);
        let checks = std::cell::Cell::new(0_usize);
        let result = tokenize(&record, &|| {
            checks.set(checks.get() + 1);
            checks.get() >= 2
        });
        let error = result.err().unwrap();
        assert!(error.starts_with("A2L_CANCELLED"), "{error}");
    }
    #[test]
    fn integer_and_decimal_metadata_are_lossless_finite_and_bounded_without_float_rounding() {
        assert_eq!(
            integer(
                b"0xffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
                true,
                false
            )
            .unwrap()
            .decimal,
            "115792089237316195423570985008687907853269984665640564039457584007913129639935"
        );
        assert!(
            integer(
                b"0x1ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
                true,
                false
            )
            .unwrap_err()
            .starts_with("A2L_INTEGER_LIMIT")
        );
        for (literal, expected) in [
            (b"+1_000".as_slice(), "1000"),
            (b"-0", "0"),
            (b"0x_FF", "255"),
        ] {
            let value = integer(literal, true, false).unwrap();
            assert_eq!(value.literal, std::str::from_utf8(literal).unwrap());
            assert_eq!(value.decimal, expected);
        }
        for bad in [
            b"1__0".as_slice(),
            b"_1",
            b"-1",
            b"+0x01",
            b"0x",
            b"0b1",
            b"1.0",
        ] {
            assert!(integer(bad, true, false).is_err());
        }
        for value in [
            b"-1e300".as_slice(),
            b"+1.230000",
            b"_1_0_",
            b".01",
            b"1.",
            b"-0E-999",
        ] {
            assert_eq!(decimal(value).unwrap().as_bytes(), value);
        }
        for bad in [
            b"NaN".as_slice(),
            b"Infinity",
            b"1e",
            b".",
            b"1e1e1",
            b"1e99999999999999999999",
        ] {
            assert!(decimal(bad).is_err());
        }
    }
}
