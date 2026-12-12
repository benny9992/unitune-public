use ecuworkbench_core::comparison::{DifferenceKind, compare_sources, observation};
use ecuworkbench_core::{CalibrationDocument, CalibrationSession};
use std::cell::Cell;

fn document(inner: &str) -> CalibrationDocument {
    CalibrationDocument::load(
        format!("<Configuration>{inner}</Configuration>").as_bytes(),
        "SYNTHETIC-comparison.m1cfg",
    )
    .unwrap()
}

// An empty comparison or position-based match would miss the edited site's exact saved value.
#[test]
fn one_cell_change_has_exact_identity_and_retains_both_sources() {
    let primary = document(
        "<Table Name='Map'><Body><Cells Type='f32' Unit='ratio'><Cell Site='0,0,0'>1.00</Cell><Cell Site='2,3,4'>2.0</Cell></Cells></Body></Table>",
    );
    let reference = document(
        "<Table Name='Map'><Body><Cells Type='f32' Unit='ratio'><Cell Site='0,0,0'>1.00</Cell><Cell Site='2,3,4'>2.5</Cell></Cells></Body></Table>",
    );
    let primary_bytes = CalibrationSession::new(primary.clone())
        .build_export()
        .unwrap();
    let reference_bytes = CalibrationSession::new(reference.clone())
        .build_export()
        .unwrap();
    let comparison = compare_sources(&primary, &reference, &|| false).unwrap();
    assert_eq!(
        comparison.rows().len(),
        1,
        "one edited stored site must produce one value difference"
    );
    let row = comparison.rows()[0];
    assert_eq!(row.kind, DifferenceKind::Value);
    let before = observation(&primary, row.primary.unwrap()).unwrap();
    let after = observation(&reference, row.reference.unwrap()).unwrap();
    assert_eq!(
        (
            before.item_name,
            before.role,
            before.coordinates,
            before.literal
        ),
        ("Map", "Body", Some([2, 3, 4]), Some("2.0"))
    );
    assert_eq!(
        (after.coordinates, after.literal),
        (Some([2, 3, 4]), Some("2.5"))
    );
    assert_eq!(comparison.primary_observations(), 3);
    assert_eq!(comparison.reference_observations(), 3);
    assert_eq!(comparison.counts().value, 1);
    assert!(!comparison.bytes_identical());
    assert_eq!(
        CalibrationSession::new(primary).build_export().unwrap(),
        primary_bytes
    );
    assert_eq!(
        CalibrationSession::new(reference).build_export().unwrap(),
        reference_bytes
    );
}

fn parameter(name: &str, native_type: &str, value: &str) -> String {
    format!(
        "<Parameter Name='{name}'><Cell Type='{native_type}' Unit='native'>{value}</Cell></Parameter>"
    )
}

// Equal f32 bits must not be confused with a numerical change; signed zero must not collapse.
#[test]
fn finite_f32_bits_and_unsupported_literals_are_distinguished() {
    let primary = document(
        &[
            parameter("Equivalent", "f32", "1.00"),
            parameter("NegativeZero", "f32", "-0.000"),
            parameter("SignedZero", "f32", "0"),
            parameter("Enum", "enum", "1"),
            parameter("NonFinite", "f32", "NaN"),
            parameter("Overflow", "f32", "1e40"),
            parameter("Underflow", "f32", "1e-50"),
        ]
        .concat(),
    );
    let reference = document(
        &[
            parameter("Equivalent", "f32", "1e0"),
            parameter("NegativeZero", "f32", "-0"),
            parameter("SignedZero", "f32", "-0"),
            parameter("Enum", "enum", "2"),
            parameter("NonFinite", "f32", "Infinity"),
            parameter("Overflow", "f32", "1e41"),
            parameter("Underflow", "f32", "1e-60"),
        ]
        .concat(),
    );
    let comparison = compare_sources(&primary, &reference, &|| false).unwrap();
    assert_eq!(
        comparison.counts().literal_only,
        6,
        "lexical differences without a supported numeric change stay literal observations"
    );
    assert_eq!(comparison.counts().value, 1);
    let row = comparison
        .rows()
        .iter()
        .find(|row| {
            observation(&primary, row.primary.unwrap())
                .unwrap()
                .item_name
                == "SignedZero"
        })
        .unwrap();
    assert_eq!(row.kind, DifferenceKind::Value);
    let equal = comparison
        .rows()
        .iter()
        .find(|row| {
            observation(&primary, row.primary.unwrap())
                .unwrap()
                .item_name
                == "Equivalent"
        })
        .unwrap();
    assert_eq!(
        observation(&primary, equal.primary.unwrap())
            .unwrap()
            .literal,
        Some("1.00")
    );
    assert_eq!(
        observation(&reference, equal.reference.unwrap())
            .unwrap()
            .literal,
        Some("1e0")
    );
}

// Ignoring empty containers or conflating missing/empty State would hide stored metadata changes.
#[test]
fn empty_container_metadata_and_opaque_states_are_observations() {
    let primary = document(
        "<Table Name='Empty'><X><Cells Type='f32' Unit='rpm'/></X><Y><Cells Type='f32' Unit='Pa'/></Y><Body><Cells Type='f32' Unit='Pa'/></Body></Table><Table Name='Flags'><Body><Cells Type='f32' Unit='ratio'><Cell Site='0,0,0'>1</Cell><Cell Site='1,0,0' State='1'>2</Cell></Cells></Body></Table>",
    );
    let reference = document(
        "<Table Name='Empty'><X><Cells Type='f64' Unit='rpm'/></X><Body><Cells Type='f32' Unit='kPa'/></Body></Table><Table Name='Flags'><Body><Cells Type='f32' Unit='ratio'><Cell Site='0,0,0' State=''>1</Cell><Cell Site='1,0,0' State='2'>2</Cell></Cells></Body></Table>",
    );
    let comparison = compare_sources(&primary, &reference, &|| false).unwrap();
    assert_eq!(comparison.counts().metadata, 4);
    assert_eq!(comparison.counts().removed, 1);
    assert_eq!(comparison.rows().len(), 5);
    let flags: Vec<_> = comparison
        .rows()
        .iter()
        .filter(|row| {
            observation(&primary, row.primary.unwrap())
                .unwrap()
                .item_name
                == "Flags"
        })
        .collect();
    assert_eq!(flags.len(), 2);
    assert_eq!(
        observation(&primary, flags[0].primary.unwrap())
            .unwrap()
            .state,
        None
    );
    assert_eq!(
        observation(&reference, flags[0].reference.unwrap())
            .unwrap()
            .state,
        Some("")
    );
    assert_eq!(
        observation(&primary, flags[1].primary.unwrap())
            .unwrap()
            .state,
        Some("1")
    );
    assert_eq!(
        observation(&reference, flags[1].reference.unwrap())
            .unwrap()
            .state,
        Some("2")
    );
}

// Differing native metadata makes a numeric comparison invalid even when both literals parse.
#[test]
fn metadata_changes_take_precedence_over_numeric_literals() {
    let primary = document(
        "<Table Name='Map'><Body><Cells Type='f32' Unit='Pa'><Cell Site='0,0,0'>100</Cell></Cells></Body></Table>",
    );
    let reference = document(
        "<Table Name='Map'><Body><Cells Type='f64' Unit='kPa'><Cell Site='0,0,0'>200</Cell></Cells></Body></Table>",
    );
    let comparison = compare_sources(&primary, &reference, &|| false).unwrap();
    assert_eq!(
        comparison.counts().metadata,
        2,
        "item container and cell metadata are separately inspected"
    );
    assert_eq!(comparison.counts().value, 0);
    let row = comparison
        .rows()
        .iter()
        .find(|row| {
            observation(&primary, row.primary.unwrap())
                .unwrap()
                .coordinates
                .is_some()
        })
        .unwrap();
    let before = observation(&primary, row.primary.unwrap()).unwrap();
    let after = observation(&reference, row.reference.unwrap()).unwrap();
    assert_eq!(
        (before.native_type, before.unit, before.literal),
        ("f32", "Pa", Some("100"))
    );
    assert_eq!(
        (after.native_type, after.unit, after.literal),
        ("f64", "kPa", Some("200"))
    );
}

// Position/name-only matching would invent differences on order changes or merge different roles/kinds.
#[test]
fn matching_uses_kind_name_role_and_canonical_stored_coordinates() {
    let primary = document(
        "<Table Name='Map'><Body><Cells Type='f32'><Cell Site='01,0,0'>1</Cell><Cell Site='0,0,2'>2</Cell></Cells></Body></Table><Parameter Name='Offset'><Cell Type='f32'>3</Cell></Parameter>",
    );
    let reordered = document(
        "<Parameter Name='Offset'><Cell Type='f32'>3</Cell></Parameter><Table Name='Map'><Body><Cells Type='f32'><Cell Site='0,0,2'>2</Cell><Cell Site='1,0,0'>1</Cell></Cells></Body></Table>",
    );
    let comparison = compare_sources(&primary, &reordered, &|| false).unwrap();
    assert!(comparison.rows().is_empty());
    assert!(!comparison.bytes_identical());
    assert_ne!(comparison.primary_hash(), comparison.reference_hash());
    let kind_before = document(
        "<Table Name='Same'><Body><Cells Type='f32'><Cell Site='0,0,0'>1</Cell></Cells></Body></Table>",
    );
    let kind_after = document("<Parameter Name='Same'><Cell Type='f32'>1</Cell></Parameter>");
    let kinds = compare_sources(&kind_before, &kind_after, &|| false).unwrap();
    assert_eq!((kinds.counts().removed, kinds.counts().added), (2, 2));
    let role_after = document(
        "<Table Name='Same'><X><Cells Type='f32'><Cell Site='0,0,0'>1</Cell></Cells></X><Body><Cells Type='f32'/></Body></Table>",
    );
    let roles = compare_sources(&kind_before, &role_after, &|| false).unwrap();
    assert_eq!((roles.counts().removed, roles.counts().added), (1, 2));
}

// A supported-content match must never hide a whole-file/unknown-XML byte difference.
#[test]
fn byte_identity_and_unmodeled_xml_changes_are_separate() {
    let primary =
        document("<Unknown Mode='one'/><Parameter Name='P'><Cell Type='f32'>1</Cell></Parameter>");
    let reference =
        document("<Unknown Mode='two'/><Parameter Name='P'><Cell Type='f32'>1</Cell></Parameter>");
    let identical = compare_sources(&primary, &primary, &|| false).unwrap();
    assert!(identical.bytes_identical());
    assert!(identical.rows().is_empty());
    let unsupported = compare_sources(&primary, &reference, &|| false).unwrap();
    assert!(!unsupported.bytes_identical());
    assert!(unsupported.rows().is_empty());
    assert_ne!(unsupported.primary_hash(), unsupported.reference_hash());
}

// A cancelled comparison must not publish even a prepared identical-source success.
#[test]
fn cancellation_rejects_before_and_during_indexing() {
    let source = document(
        "<Table Name='Map'><X><Cells Type='f32'><Cell Site='0,0,0'>1000</Cell></Cells></X><Body><Cells Type='f32'><Cell Site='0,0,0'>1</Cell><Cell Site='1,0,0'>2</Cell></Cells></Body></Table>",
    );
    assert!(
        compare_sources(&source, &source, &|| true)
            .unwrap_err()
            .to_string()
            .contains("COMPARISON_CANCELLED")
    );
    let calls = Cell::new(0);
    let result = compare_sources(&source, &source, &|| {
        calls.set(calls.get() + 1);
        calls.get() >= 8
    });
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("COMPARISON_CANCELLED")
    );
}

// Public sample expectations are hand-written; accidentally shipping private/generated content cannot satisfy them.
#[test]
fn packaged_synthetic_pair_has_one_value_one_metadata_and_one_removed_cell() {
    let primary = CalibrationDocument::load(
        include_bytes!("assets/SYNTHETIC-comparison-primary.m1cfg"),
        "SYNTHETIC-comparison-primary.m1cfg",
    )
    .unwrap();
    let reference = CalibrationDocument::load(
        include_bytes!("assets/SYNTHETIC-comparison-reference.m1cfg"),
        "SYNTHETIC-comparison-reference.m1cfg",
    )
    .unwrap();
    let comparison = compare_sources(&primary, &reference, &|| false).unwrap();
    assert_eq!(comparison.rows().len(), 3);
    assert_eq!(
        (
            comparison.counts().value,
            comparison.counts().metadata,
            comparison.counts().removed
        ),
        (1, 1, 1)
    );
    let value = comparison
        .rows()
        .iter()
        .find(|row| row.kind == DifferenceKind::Value)
        .unwrap();
    assert_eq!(
        observation(&primary, value.primary.unwrap())
            .unwrap()
            .literal,
        Some("-5")
    );
    assert_eq!(
        observation(&reference, value.reference.unwrap())
            .unwrap()
            .literal,
        Some("-6")
    );
    let removed = comparison
        .rows()
        .iter()
        .find(|row| row.kind == DifferenceKind::Removed)
        .unwrap();
    assert_eq!(
        observation(&primary, removed.primary.unwrap())
            .unwrap()
            .coordinates,
        Some([2, 0, 0])
    );
}

fn grid(nx: u32, ny: u32, nz: u32, edits: &[([u32; 3], &str)]) -> CalibrationDocument {
    use std::fmt::Write;
    let mut xml = String::from("<Table Name='Large'><Body><Cells Type='f32' Unit='ratio'>");
    for z in 0..nz {
        for y in 0..ny {
            for x in 0..nx {
                let value = edits
                    .iter()
                    .find(|(site, _)| *site == [x, y, z])
                    .map_or("1", |(_, value)| *value);
                write!(xml, "<Cell Site='{x},{y},{z}'>{value}</Cell>").unwrap();
            }
        }
    }
    xml.push_str("</Cells></Body></Table>");
    document(&xml)
}

// Truncated indexing or plane alignment by a guessed active shape would miss the last stored cell.
#[test]
fn rectangular_and_5760_cell_multiplane_sources_retain_last_difference() {
    for (nx, ny, nz, expected_observations, edits) in [
        (32, 32, 1, 1025, vec![([0, 0, 0], "2"), ([31, 31, 0], "3")]),
        (
            40,
            24,
            6,
            5761,
            vec![([0, 0, 0], "2"), ([17, 9, 3], "4"), ([39, 23, 5], "3")],
        ),
    ] {
        let primary = grid(nx, ny, nz, &[]);
        let reference = grid(nx, ny, nz, &edits);
        let comparison = compare_sources(&primary, &reference, &|| false).unwrap();
        assert_eq!(comparison.primary_observations(), expected_observations);
        assert_eq!(comparison.reference_observations(), expected_observations);
        assert_eq!(comparison.counts().value, edits.len());
        let actual: Vec<_> = comparison
            .rows()
            .iter()
            .map(|row| {
                assert_eq!(row.kind, DifferenceKind::Value);
                let before = observation(&primary, row.primary.unwrap()).unwrap();
                let after = observation(&reference, row.reference.unwrap()).unwrap();
                assert_eq!(before.literal, Some("1"));
                (after.coordinates.unwrap(), after.literal.unwrap())
            })
            .collect();
        assert_eq!(actual, edits);
    }
}

// Limiting cells alone admits an excessive union of empty item observations and duplicate indexing buffers.
#[test]
fn aggregate_limit_rejects_empty_item_union_before_building_results() {
    use std::fmt::Write;
    let mut xml = String::new();
    for item in 0..500_001 {
        write!(xml, "<Table Name='I{item}'/>").unwrap();
    }
    let source = document(&xml);
    assert_eq!(source.items().len(), 500_001);
    let result = compare_sources(&source, &source, &|| false);
    assert!(result.unwrap_err().to_string().contains("COMPARISON_LIMIT"));
    drop(source);
    let permitted = document(xml.strip_suffix("<Table Name='I500000'/>").unwrap());
    let at_limit = compare_sources(&permitted, &permitted, &|| false).unwrap();
    assert_eq!(at_limit.primary_observations(), 500_000);
    assert_eq!(at_limit.reference_observations(), 500_000);
    assert!(
        at_limit.rows().is_empty(),
        "the inclusive aggregate limit remains usable"
    );
}

// Display placeholders must never conceal the actual Body or axis container declarations.
#[test]
fn overridden_cells_do_not_hide_declared_container_metadata() {
    let primary = document(
        "<Table Name='Override'><X><Cells Type='f32' Unit='rpm'><Cell Site='0,0,0' Type='f64' Unit='Hz'>1</Cell></Cells></X><Body><Cells Type='f32' Unit='Pa'><Cell Site='0,0,0' Type='f64' Unit='K'>1</Cell></Cells></Body></Table>",
    );
    let reference = document(
        "<Table Name='Override'><X><Cells Type='enum' Unit='r/min'><Cell Site='0,0,0' Type='f64' Unit='Hz'>1</Cell></Cells></X><Body><Cells Type='enum' Unit='kPa'><Cell Site='0,0,0' Type='f64' Unit='K'>1</Cell></Cells></Body></Table>",
    );
    assert_eq!(
        primary.items()[0].native_type(),
        "(metadata differs)",
        "legacy inspection labels are retained"
    );
    assert_eq!(primary.items()[0].axes()[0].unit(), "(metadata differs)");
    let comparison = compare_sources(&primary, &reference, &|| false).unwrap();
    assert_eq!(
        comparison.counts().metadata,
        2,
        "actual Body and X declarations remain independently visible"
    );
    assert_eq!(comparison.rows().len(), 2);
    let body = comparison
        .rows()
        .iter()
        .find(|row| observation(&primary, row.primary.unwrap()).unwrap().role == "Item")
        .unwrap();
    assert_eq!(
        observation(&primary, body.primary.unwrap())
            .unwrap()
            .native_type,
        "f32"
    );
    assert_eq!(
        observation(&reference, body.reference.unwrap())
            .unwrap()
            .native_type,
        "enum"
    );
}

// Missing, empty and absent container declarations must not be flattened into the same empty label.
#[test]
fn declared_container_presence_and_empty_attributes_are_distinct() {
    let primary = document(
        "<Table Name='A'><X><Cells/></X><Body><Cells/></Body></Table><Table Name='B'><X/></Table>",
    );
    let reference = document(
        "<Table Name='A'><X><Cells Type='' Unit=''/></X><Body><Cells Type='' Unit=''/></Body></Table><Table Name='B'><X><Cells/></X><Body><Cells/></Body></Table>",
    );
    let comparison = compare_sources(&primary, &reference, &|| false).unwrap();
    assert_eq!(
        comparison.counts().metadata,
        4,
        "A Body+X attribute presence and B Body+X container presence are distinct"
    );
    let a = comparison
        .rows()
        .iter()
        .find(|row| {
            let value = observation(&primary, row.primary.unwrap()).unwrap();
            value.item_name == "A" && value.role == "Item"
        })
        .unwrap();
    assert_eq!(
        observation(&primary, a.primary.unwrap())
            .unwrap()
            .declared_native_type,
        None
    );
    assert_eq!(
        observation(&reference, a.reference.unwrap())
            .unwrap()
            .declared_native_type,
        Some("")
    );
    let b = comparison
        .rows()
        .iter()
        .find(|row| {
            let value = observation(&primary, row.primary.unwrap()).unwrap();
            value.item_name == "B" && value.role == "Item"
        })
        .unwrap();
    assert_eq!(
        observation(&primary, b.primary.unwrap())
            .unwrap()
            .container_present,
        Some(false)
    );
    assert_eq!(
        observation(&reference, b.reference.unwrap())
            .unwrap()
            .container_present,
        Some(true)
    );
}

// Entity/nested XML decoded text is not a supported original numeric spelling and must stay exact.
#[test]
fn raw_numeric_source_spelling_is_preserved_without_entity_coercion() {
    let xml = "<Configuration><Parameter Name='Entity'><Cell Type='f32'>&#49;</Cell></Parameter><Parameter Name='Nested'><Cell Type='f32'><!--keep-->1</Cell></Parameter></Configuration>";
    let reference = document(
        "<Parameter Name='Entity'><Cell Type='f32'>2</Cell></Parameter><Parameter Name='Nested'><Cell Type='f32'>2</Cell></Parameter>",
    );
    let mut le = vec![0xff, 0xfe];
    le.extend(xml.encode_utf16().flat_map(u16::to_le_bytes));
    let mut be = vec![0xfe, 0xff];
    be.extend(xml.encode_utf16().flat_map(u16::to_be_bytes));
    for bytes in [xml.as_bytes().to_vec(), le, be] {
        let primary = CalibrationDocument::load(&bytes, "SYNTHETIC-raw-spelling.m1cfg").unwrap();
        assert_eq!(
            primary.items()[0].cells()[0].original_text(),
            "1",
            "legacy decoded text is retained"
        );
        let comparison = compare_sources(&primary, &reference, &|| false).unwrap();
        assert_eq!(
            comparison.counts().literal_only,
            2,
            "raw entity and nested syntax must not become numeric changes"
        );
        let row = comparison.rows()[0];
        assert_eq!(
            observation(&primary, row.primary.unwrap()).unwrap().literal,
            Some("&#49;")
        );
        assert_eq!(
            observation(&primary, comparison.rows()[1].primary.unwrap())
                .unwrap()
                .literal,
            Some("<!--keep-->1")
        );
        assert_eq!(
            CalibrationSession::new(primary).build_export().unwrap(),
            bytes
        );
    }
}

// Comparing numeric text must be independent of edit eligibility while keeping syntax/format boundaries explicit.
#[test]
fn cdata_wrapper_only_is_hash_difference_and_flagged_values_remain_numeric() {
    let primary = document(
        "<Parameter Name='Cdata'><Cell Type='f32'>1</Cell></Parameter><Parameter Name='Flagged'><Cell Type='f32' State='1'>1</Cell></Parameter>",
    );
    let reference = document(
        "<Parameter Name='Cdata'><Cell Type='f32'> <![CDATA[ 1 ]]> </Cell></Parameter><Parameter Name='Flagged'><Cell Type='f32' State='1'>2</Cell></Parameter>",
    );
    assert!(!primary.items()[1].cells()[0].is_editable());
    let comparison = compare_sources(&primary, &reference, &|| false).unwrap();
    assert!(!comparison.bytes_identical());
    assert_eq!(comparison.rows().len(), 1);
    assert_eq!(comparison.rows()[0].kind, DifferenceKind::Value);
    assert_eq!(
        observation(&primary, comparison.rows()[0].primary.unwrap())
            .unwrap()
            .item_name,
        "Flagged"
    );
}
