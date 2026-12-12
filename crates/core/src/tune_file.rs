//! Load a CFG unchanged, or import a bounded native package calibration as a merge CFG.
//!
//! Archive imports are deliberately not an archive writer or a complete hardware backup.
//! The original archive remains immutable; unsupported assignments are named omissions.
use crate::{
    CalibrationDocument, CalibrationExportReceipt, CalibrationItemKind, CalibrationSession,
    MAX_CELLS, MAX_FILE_BYTES, Result, fail, package_units::PackageUnits,
};
use roxmltree::{Document, Node};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

mod records;

const ARCHIVE_MAGIC: &[u8] = b"\xff\xff\0\0Mo\0\x1e\x01\0\0\x14";
const MAX_ARCHIVE: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct ArchiveOmission {
    pub name: String,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct ArchiveSource {
    /// Verified original file path at load time. Byte-only imports have no file provenance.
    pub source_path: Option<PathBuf>,
    pub name: String,
    pub sha256: String,
    pub imported_items: usize,
    pub omitted_items: usize,
    pub omissions: Vec<ArchiveOmission>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct LoadedTune {
    pub document: CalibrationDocument,
    pub package_units: Option<PackageUnits>,
    pub archive_source: Option<ArchiveSource>,
    /// An archive's values as one run of bytes from address 0, which is
    /// how the ECU holds them. None for a tune that is not an archive.
    pub memory: Option<Vec<u8>>,
    /// Where each table's values sit in `memory`, by the table's name:
    /// the place of its first value and how many it holds along each
    /// axis. A value is four bytes, and they run along the first axis
    /// first.
    pub places: std::collections::BTreeMap<String, (usize, [usize; 3])>,
    /// What M1 Tune handed the ECU when this archive's tune was saved in
    /// it, and the serial number of that ECU: see
    /// [`crate::package_units::saved_file`]. None for a tune that is not
    /// an archive, or an archive nobody has saved a tune into.
    pub saved_file: Option<(Vec<u8>, Option<u32>)>,
}

/// The values in the tuning data file read whole from an ECU, as one
/// run of bytes from address 0, and the firmware ID the file names.
pub fn values_in_ecu_file(file: &[u8]) -> Result<(Vec<u8>, String)> {
    records::ecu_values(file)
}

impl LoadedTune {
    pub fn load_file(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let mut file = File::open(path).map_err(|e| fail(format!("Cannot open tune: {e}")))?;
        let mut prefix = Vec::new();
        file.by_ref()
            .take(12)
            .read_to_end(&mut prefix)
            .map_err(|e| fail(format!("Cannot read tune: {e}")))?;
        if prefix != ARCHIVE_MAGIC {
            // Keep the existing CFG file locking, provenance and export drift checks intact.
            return Ok(Self {
                document: CalibrationDocument::load_file(path)?,
                package_units: None,
                archive_source: None,
                memory: None,
                places: Default::default(),
                saved_file: None,
            });
        }
        // Reopen through the ordinary-file identity reader. No path is inferred from a name.
        let absolute = std::path::absolute(path).map_err(|e| fail(e.to_string()))?;
        let source = crate::offline_file::SourceFile::open(&absolute, MAX_ARCHIVE).map_err(fail)?;
        let mut loaded = Self::from_bytes(
            &source.bytes,
            source
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy(),
        )?;
        let archive = loaded
            .archive_source
            .as_mut()
            .ok_or_else(|| fail("Tune source changed while selecting the archive reader"))?;
        let units = loaded
            .package_units
            .take()
            .ok_or_else(|| fail("Archive definition provenance is missing"))?;
        loaded.package_units = Some(units.with_source_file(&source)?);
        archive.source_path = Some(source.path);
        Ok(loaded)
    }

    pub fn from_bytes(bytes: &[u8], source_name: impl Into<String>) -> Result<Self> {
        Self::read(bytes, source_name.into(), false, None)
    }

    /// As `from_bytes`, but an archive of a firmware not seen before is
    /// read as far as it describes itself: a table the strict reader does
    /// not recognise is left out of the binding, not a reason to refuse.
    pub fn from_bytes_leaving_out(bytes: &[u8], source_name: impl Into<String>) -> Result<Self> {
        Self::read(bytes, source_name.into(), true, None)
    }

    /// An archive read as `from_bytes_leaving_out` reads it, but with the
    /// values taken from `memory`: what an ECU running the same package
    /// holds from address 0. The archive says what each value is; the ECU
    /// says what it is set to.
    pub fn from_bytes_with_memory(
        bytes: &[u8],
        source_name: impl Into<String>,
        memory: &[u8],
    ) -> Result<Self> {
        if !bytes.starts_with(ARCHIVE_MAGIC) {
            return Err(fail(
                "Values read from an ECU can only be laid over a package archive.",
            ));
        }
        Self::read(bytes, source_name.into(), true, Some(memory))
    }

    fn read(
        bytes: &[u8],
        source_name: String,
        leave_out: bool,
        from_ecu: Option<&[u8]>,
    ) -> Result<Self> {
        if !bytes.starts_with(ARCHIVE_MAGIC) {
            return Ok(Self {
                document: CalibrationDocument::load(bytes, source_name)?,
                package_units: None,
                archive_source: None,
                memory: None,
                places: Default::default(),
                saved_file: None,
            });
        }
        let units = if leave_out {
            PackageUnits::from_bytes_leaving_out(bytes)?
        } else {
            PackageUnits::from_bytes(bytes, &source_name)?
        };
        let payload = crate::package_units::archive_payload(bytes)?;
        let package = records::archive_package(&payload)?;
        let layers = crate::package_units::decode_layers(&package)?;
        let mut definitions = layers
            .iter()
            .filter(|layer| layer.starts_with(b"Mo\0\0\x02\x01\0\x2c"));
        let definition = definitions
            .next()
            .ok_or_else(|| fail("Archive has no TuneConfig definition"))?;
        if definitions.next().is_some() {
            return Err(fail("Archive has ambiguous TuneConfig definitions"));
        }
        let text = std::str::from_utf8(&definition[12..])
            .map_err(|_| fail("Archive TuneConfig must be UTF-8"))?;
        // PackageUnits performed bounded XML/DTD validation before this parser is reached.
        let xml =
            Document::parse(text).map_err(|e| fail(format!("Invalid archive TuneConfig: {e}")))?;
        let root = xml.root_element();
        let device = child(root, "Device")?;
        let tune_data = child(device, "TuneData")?;
        let firmware = attribute(tune_data, "FirmwareID")?;
        let section = tune_data
            .children()
            .filter(|n| n.has_tag_name("Section"))
            .filter(|n| n.attribute("Base") == Some("0"))
            .collect::<Vec<_>>();
        if section.len() != 1 {
            return Err(fail(
                "Archive needs one unambiguous Base 0 calibration section",
            ));
        }
        if section[0].attribute("Name") != Some(".ecu_cal")
            || section[0].attribute("Read") != Some("1")
            || section[0].attribute("Write") != Some("1")
        {
            return Err(fail(
                "Archive Base 0 must declare a readable, writable .ecu_cal section",
            ));
        }
        let section_size = integer(attribute(section[0], "Size")?)?;
        let mut memory =
            records::Memory::load(&package, &layers, firmware, section_size, leave_out)?;
        if let Some(image) = from_ecu {
            memory.overlay(image)?;
        }
        let image = memory.image();
        validate_storage_ranges(device, section_size)?;
        // The ECU model decides what the stored hardware assignments mean.
        let model = root
            .children()
            .find(|n| n.has_tag_name("System"))
            .and_then(|system| system.children().find(|n| n.has_tag_name("TargetModel")))
            .and_then(|target| target.attribute("ID"))
            .and_then(crate::ecu::m1_hardware::Model::find);
        let enums = read_enums(root)?;
        let mut importer = Importer {
            memory: &memory,
            enums,
            count: 0,
            names: HashSet::new(),
            omissions: Vec::new(),
            items: 0,
            places: Default::default(),
        };
        let mut output = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Configuration><Group Name=\"\">\n",
        );
        for node in device.descendants().filter(|n| n.is_element()) {
            let tag = node.tag_name().name();
            if matches!(tag, "BuiltIn.Parameter" | "BuiltIn.Table") {
                let name = canonical_name(node)?;
                if !importer.names.insert(name.clone()) {
                    return Err(fail(format!("Ambiguous archive calibration item {name}")));
                }
                let before = importer.count;
                let item = if tag == "BuiltIn.Parameter" {
                    importer.parameter(node, &name)
                } else {
                    importer.table(node, &name)
                };
                match item {
                    Ok(item) => {
                        output.push_str(&item);
                        importer.items += 1;
                    }
                    Err(ItemError::Unsupported(reason)) => {
                        importer.count = before;
                        importer.omissions.push(ArchiveOmission { name, reason });
                    }
                    Err(ItemError::Invalid(error)) => return Err(error),
                }
                if output.len() > MAX_FILE_BYTES {
                    return Err(fail(
                        "Imported archive calibration exceeds the 32 MiB CFG limit",
                    ));
                }
            } else if matches!(
                tag,
                "BuiltIn.IOResourceParameter" | "BuiltIn.IOResourceConstant"
            ) && let Some(assigned) =
                model.and_then(|model| importer.assignment(node, model))
            {
                // Written as M1 Tune writes it in a tune file: the name of the
                // input or output. View only; it is never part of an export.
                let name = canonical_name(node)?;
                if importer.names.insert(name.clone()) {
                    output.push_str(&format!(
                        "<Parameter Name=\"{}\"><Cell Type=\"enum\">{}</Cell></Parameter>\n",
                        escape(&name),
                        escape(assigned)
                    ));
                }
            } else if matches!(
                tag,
                "BuiltIn.IOResourceParameter"
                    | "BuiltIn.CalibrationParameter"
                    | "BuiltIn.CalibrationTable"
            ) {
                importer.omissions.push(ArchiveOmission { name: canonical_name(node)?, reason: if tag == "BuiltIn.IOResourceParameter" { "Hardware resource assignments require external hardware metadata" } else { "Factory calibration definitions are outside the runtime parameter/table importer" }.into() });
            } else if tag == "BuiltIn.IOCharacteristic"
                && node
                    .children()
                    .find(|n| n.has_tag_name("Properties"))
                    .and_then(|p| p.children().find(|n| n.has_tag_name("Value")))
                    .and_then(|v| v.children().find(|n| n.has_tag_name("Address")))
                    .is_some_and(|a| a.attribute("Base") == Some("0"))
            {
                importer.omissions.push(ArchiveOmission {
                    name: canonical_name(node)?,
                    reason: "Hardware I/O characteristic requires its resource/schema context"
                        .into(),
                });
            }
        }
        output.push_str("</Group></Configuration>\n");
        if importer.items == 0 {
            return Err(fail(
                "Archive contains no supported stored runtime calibration items",
            ));
        }
        let document = CalibrationDocument::load(output.as_bytes(), imported_name(&source_name))?;
        // Fail atomically if known table definitions do not bind this derived snapshot.
        units.bind(&document)?;
        let places = std::mem::take(&mut importer.places);
        let source = ArchiveSource { source_path: None, name: source_name, sha256: crate::parser::hash(bytes), imported_items: importer.items,
            omitted_items: importer.omissions.len(), omissions: importer.omissions,
            warnings: vec!["Imported stored runtime definitions include items that M1 Tune may hide; native visibility is not reproduced.".into(),
                "Export includes changed items only. An edited table includes all current cells, axes and State; untouched other items are excluded. This merge .m1cfg does not repack the archive or back up omitted hardware and factory definitions.".into()] };
        Ok(Self {
            document,
            package_units: Some(units),
            archive_source: Some(source),
            memory: Some(image),
            places,
            saved_file: crate::package_units::saved_file(&package),
        })
    }
}

/// Build a changed-item merge CFG from edits to a frozen imported snapshot.
///
/// Importing untouched manual calibration fields can switch native factory
/// selections to Manual, so unrelated items must be absent. M1 Tune requires a
/// complete edited table: its current axes, body values and State are retained.
/// File-backed CFG documents retain their ordinary original-preserving exporter.
pub fn build_staged_merge(session: &CalibrationSession) -> Result<Vec<u8>> {
    if session.document().source_path().is_some() {
        return Err(fail(
            "Use the ordinary configuration exporter for a file-backed CFG",
        ));
    }
    let changes = session.changes();
    if changes.is_empty() {
        return Err(fail(
            "Stage at least one edit before exporting an archive merge",
        ));
    }
    let changed_ids = changes
        .iter()
        .map(|change| (change.cell_id.as_str(), change))
        .collect::<HashMap<_, _>>();
    let mut selected_items = HashMap::new();
    let mut changed_body_cells = 0usize;
    for item in session.document().items() {
        let selected = item
            .cells()
            .iter()
            .filter_map(|cell| changed_ids.get(cell.id()).map(|change| (cell, *change)))
            .collect::<Vec<_>>();
        if selected.is_empty() {
            continue;
        }
        // A hardware assignment is a single enum label, written as a tune
        // file writes it.
        let label = item.kind() == CalibrationItemKind::Parameter
            && item.cells().len() == 1
            && selected
                .iter()
                .all(|(cell, _)| cell.native_type() == "enum");
        if label {
            if selected_items.insert(item.name(), item.kind()).is_some() {
                return Err(fail("Ambiguous changed archive item name"));
            }
            changed_body_cells += selected.len();
            continue;
        }
        if item.native_type() != "f32"
            || selected.iter().any(|(cell, _)| {
                !cell.is_editable()
                    || cell.native_type() != item.native_type()
                    || cell.unit() != item.unit()
            })
        {
            return Err(fail(
                "Archive merge contains an unsupported changed body value",
            ));
        }
        if item.kind() == CalibrationItemKind::Parameter
            && (item.cells().len() != 1 || selected.len() != 1)
        {
            return Err(fail(
                "Archive merge requires an unambiguous scalar parameter",
            ));
        }
        if selected_items.insert(item.name(), item.kind()).is_some() {
            return Err(fail("Ambiguous changed archive item name"));
        }
        changed_body_cells += selected.len();
    }
    if changed_body_cells != changes.len() {
        return Err(fail(
            "Archive merge can export only explicitly changed body cells",
        ));
    }
    // The normal in-memory exporter applies every validated staged native value
    // while retaining exact source spelling and metadata on the complete items.
    let current = session.build_export()?;
    let text = std::str::from_utf8(&current)
        .map_err(|_| fail("Archive merge requires a UTF-8 imported snapshot"))?;
    let xml = Document::parse(text)
        .map_err(|error| fail(format!("Invalid current archive snapshot: {error}")))?;
    let mut output = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Configuration><Group Name=\"\">\n",
    );
    let mut written = HashSet::new();
    for node in xml
        .descendants()
        .filter(|node| node.is_element() && matches!(node.tag_name().name(), "Parameter" | "Table"))
    {
        let name = attribute(node, "Name")?;
        let Some(kind) = selected_items.get(name) else {
            continue;
        };
        let matching_kind = matches!(
            (kind, node.tag_name().name()),
            (CalibrationItemKind::Parameter, "Parameter") | (CalibrationItemKind::Table, "Table")
        );
        if !matching_kind || !written.insert(name) {
            return Err(fail("Ambiguous changed archive item XML"));
        }
        output.push_str(
            text.get(node.range())
                .ok_or_else(|| fail("Invalid archive item byte span"))?,
        );
        output.push('\n');
        if output.len() > MAX_FILE_BYTES {
            return Err(fail("Archive merge CFG exceeds the 32 MiB limit"));
        }
    }
    if written.len() != selected_items.len() {
        return Err(fail(
            "Changed archive item is missing from the current snapshot",
        ));
    }
    output.push_str("</Group></Configuration>\n");
    if output.len() > MAX_FILE_BYTES {
        return Err(fail("Archive merge CFG exceeds the 32 MiB limit"));
    }
    Ok(output.into_bytes())
}

/// Publish the changed-item merge using the existing verified, exclusive writer.
pub fn export_staged_merge_file(
    session: &CalibrationSession,
    path: impl AsRef<Path>,
) -> Result<CalibrationExportReceipt> {
    let bytes = build_staged_merge(session)?;
    let document = CalibrationDocument::load(&bytes, "Archive staged changes.m1cfg")?;
    let mut receipt = CalibrationSession::new(document).export_file(path)?;
    receipt.change_count = session.changes().len();
    Ok(receipt)
}

fn imported_name(name: &str) -> String {
    let name = Path::new(name)
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    let lower = name.to_ascii_lowercase();
    let stem = [".m1pkg-archive", ".m1pkg.archive"]
        .iter()
        .find_map(|suffix| {
            lower
                .ends_with(suffix)
                .then(|| &name[..name.len() - suffix.len()])
        })
        .unwrap_or(&name);
    format!("{stem}-imported.m1cfg")
}
fn child<'a, 'input>(node: Node<'a, 'input>, name: &str) -> Result<Node<'a, 'input>> {
    let mut matches = node.children().filter(|n| n.has_tag_name(name));
    let first = matches
        .next()
        .ok_or_else(|| fail(format!("Missing archive {name}")))?;
    if matches.next().is_some() {
        return Err(fail(format!("Ambiguous archive {name}")));
    }
    Ok(first)
}
fn optional_child<'a, 'input>(
    node: Node<'a, 'input>,
    name: &str,
) -> Result<Option<Node<'a, 'input>>> {
    let mut matches = node.children().filter(|n| n.has_tag_name(name));
    let first = matches.next();
    if matches.next().is_some() {
        return Err(fail(format!("Ambiguous archive {name}")));
    }
    Ok(first)
}
fn attribute<'a, 'input>(node: Node<'a, 'input>, name: &str) -> Result<&'a str> {
    node.attribute(name)
        .filter(|s| !s.is_empty() && s.len() <= 4096)
        .ok_or_else(|| fail(format!("Missing or excessive archive {name}")))
}
fn integer(text: &str) -> Result<usize> {
    if let Some(text) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        usize::from_str_radix(text, 16)
    } else {
        text.parse()
    }
    .map_err(|_| fail("Invalid archive integer"))
}
fn canonical_name(node: Node<'_, '_>) -> Result<String> {
    let mut names = Vec::new();
    for parent in node
        .ancestors()
        .filter(|n| n.is_element() && n.tag_name().name().starts_with("BuiltIn."))
    {
        names.push(attribute(parent, "Name")?);
    }
    names.reverse();
    let result = names.join(".");
    if result.is_empty() || result.len() > 4096 {
        return Err(fail("Invalid archive calibration path"));
    }
    Ok(result)
}
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Claim stored runtime fields before omitting unsupported items. Two exported names
/// must never address the same bytes and overwrite one another when M1 merges a CFG.
fn validate_storage_ranges(device: Node<'_, '_>, section_size: usize) -> Result<()> {
    let mut ranges = Vec::new();
    for node in device.descendants().filter(|n| n.is_element()) {
        match node.tag_name().name() {
            "BuiltIn.Parameter" => {
                let value = child(child(node, "Properties")?, "Value")?;
                if matches!(
                    attribute(value, "Type")?,
                    "f32" | "s32" | "u32" | "enum" | "s32e7"
                ) {
                    claim_range(&mut ranges, value, 1, 4, section_size)?;
                }
            }
            "BuiltIn.Table" => {
                let properties = child(node, "Properties")?;
                let mut count = 1usize;
                for axis_name in ["X", "Y", "Z"] {
                    if let Some(axis) = optional_child(properties, axis_name)? {
                        let sites = integer(attribute(axis, "MaxSites")?)?;
                        if sites == 0 {
                            return Err(fail("Invalid zero archive table capacity"));
                        }
                        count = count
                            .checked_mul(sites)
                            .filter(|n| *n <= MAX_CELLS)
                            .ok_or_else(|| fail("Archive table capacity exceeds its limit"))?;
                        let value = child(axis, "Value")?;
                        if optional_child(value, "Address")?.is_some() {
                            claim_range(&mut ranges, value, sites, 4, section_size)?;
                        }
                    }
                }
                claim_range(
                    &mut ranges,
                    child(child(properties, "Body")?, "Value")?,
                    count,
                    4,
                    section_size,
                )?;
            }
            "BuiltIn.IOResourceParameter" => {
                claim_range(
                    &mut ranges,
                    child(child(node, "Properties")?, "Value")?,
                    1,
                    20,
                    section_size,
                )?;
            }
            _ => {}
        }
    }
    ranges.sort_unstable();
    if ranges.windows(2).any(|pair| pair[0].1 > pair[1].0) {
        return Err(fail(
            "Archive runtime definitions have overlapping storage addresses",
        ));
    }
    Ok(())
}
fn claim_range(
    ranges: &mut Vec<(usize, usize)>,
    value: Node<'_, '_>,
    count: usize,
    width: usize,
    section_size: usize,
) -> Result<()> {
    let address = child(value, "Address")?;
    if integer(attribute(address, "Base")?)? != 0 {
        return Err(fail(
            "Only Base 0 runtime calibration addresses are supported",
        ));
    }
    let start = integer(attribute(address, "Offset")?)?;
    let end = start
        .checked_add(
            count
                .checked_mul(width)
                .ok_or_else(|| fail("Archive address size overflow"))?,
        )
        .ok_or_else(|| fail("Archive address overflow"))?;
    if !start.is_multiple_of(4) || end > section_size {
        return Err(fail(
            "Archive runtime definition address is unaligned or unavailable",
        ));
    }
    ranges.push((start, end));
    Ok(())
}

struct Enumeration {
    values: Vec<(u32, String)>,
    labels: HashMap<u32, String>,
}
fn read_enums(root: Node<'_, '_>) -> Result<HashMap<String, Enumeration>> {
    let table = child(root, "EnumTable")?;
    let mut result = HashMap::new();
    for entry in table.children().filter(|n| n.has_tag_name("Enum")) {
        let id = attribute(entry, "ID")?.to_owned();
        let mut values = Vec::new();
        let mut labels = HashMap::new();
        let mut names = HashSet::new();
        for value in entry.children().filter(|n| n.has_tag_name("EnumItem")) {
            let text = attribute(value, "Value")?;
            let parsed =
                if let Some(text) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
                    i64::from_str_radix(text, 16)
                } else {
                    text.parse::<i64>()
                }
                .map_err(|_| fail("Invalid archive enum value"))?;
            if !(-2_147_483_648..=4_294_967_295).contains(&parsed) {
                return Err(fail("Archive enum value exceeds 32 bits"));
            }
            let raw = parsed as u32;
            let label = attribute(value, "Name")?.to_owned();
            if !names.insert(label.clone()) {
                return Err(fail("Ambiguous archive enum names"));
            }
            if labels.insert(raw, label.clone()).is_some() {
                return Err(fail("Ambiguous archive enum labels"));
            }
            values.push((raw, label));
        }
        if values.is_empty() || result.insert(id, Enumeration { values, labels }).is_some() {
            return Err(fail("Empty or ambiguous archive enumeration"));
        }
    }
    Ok(result)
}

struct Importer<'a> {
    memory: &'a records::Memory,
    enums: HashMap<String, Enumeration>,
    count: usize,
    items: usize,
    names: HashSet<String>,
    omissions: Vec<ArchiveOmission>,
    places: std::collections::BTreeMap<String, (usize, [usize; 3])>,
}
enum ItemError {
    Unsupported(String),
    Invalid(crate::CalibrationError),
}
impl From<crate::CalibrationError> for ItemError {
    fn from(error: crate::CalibrationError) -> Self {
        Self::Invalid(error)
    }
}
type ItemResult<T> = std::result::Result<T, ItemError>;
impl Importer<'_> {
    fn enumeration(&self, value: Node<'_, '_>) -> Result<&Enumeration> {
        self.enums
            .get(attribute(value, "EnumID")?)
            .ok_or_else(|| fail("Missing archive enum definition"))
    }
    fn stored(
        &mut self,
        value: Node<'_, '_>,
        index: usize,
        axis: bool,
    ) -> ItemResult<(String, u8)> {
        let address = child(value, "Address")?;
        if integer(attribute(address, "Base")?)? != 0 {
            return Err(fail("Only Base 0 runtime calibration addresses are supported").into());
        }
        let offset = integer(attribute(address, "Offset")?)?
            .checked_add(
                index
                    .checked_mul(4)
                    .ok_or_else(|| fail("Archive address overflow"))?,
            )
            .ok_or_else(|| fail("Archive address overflow"))?;
        let (bytes, state) = self.memory.word(offset)?;
        let bits = u32::from_be_bytes(bytes);
        let text = match attribute(value, "Type")? {
            "f32" => {
                let number = f32::from_bits(bits);
                if !number.is_finite() {
                    return Err(ItemError::Unsupported("Non-finite stored value cannot be represented faithfully by the CFG importer".into()));
                }
                crate::number::canonical(number)
            }
            "s32" => (bits as i32).to_string(),
            "u32" => bits.to_string(),
            "enum" if axis => {
                self.enumeration(value)?
                    .labels
                    .get(&bits)
                    .ok_or_else(|| fail("Stored enum axis value is undefined"))?;
                (bits as i32).to_string()
            }
            "enum" => self
                .enumeration(value)?
                .labels
                .get(&bits)
                .cloned()
                .ok_or_else(|| fail("Stored enum value is undefined"))?,
            other => {
                return Err(ItemError::Unsupported(format!(
                    "Unsupported stored calibration type {other}"
                )));
            }
        };
        self.count = self
            .count
            .checked_add(1)
            .filter(|count| *count <= MAX_CELLS)
            .ok_or_else(|| fail("Imported archive exceeds the calibration cell limit"))?;
        Ok((text, state))
    }
    /// The input or output a hardware assignment names, when this ECU
    /// model's hardware table can tell.
    fn assignment(
        &self,
        node: Node<'_, '_>,
        model: &'static crate::ecu::m1_hardware::Model,
    ) -> Option<&'static str> {
        use crate::ecu::m1_hardware::ASSIGNMENT_WORDS;
        let value = node
            .children()
            .find(|n| n.has_tag_name("Properties"))?
            .children()
            .find(|n| n.has_tag_name("Value"))?;
        if node.has_tag_name("BuiltIn.IOResourceConstant") {
            let code = value
                .children()
                .find(|n| n.has_tag_name("Constant"))?
                .attribute("Value")?;
            return model.name_of(code);
        }
        let address = value.children().find(|n| n.has_tag_name("Address"))?;
        if address.attribute("Base") != Some("0") {
            return None;
        }
        let offset = integer(address.attribute("Offset")?).ok()?;
        let mut words = [0u32; ASSIGNMENT_WORDS];
        for (index, word) in words.iter_mut().enumerate() {
            let (bytes, _) = self.memory.word(offset.checked_add(index * 4)?).ok()?;
            *word = u32::from_be_bytes(bytes);
        }
        model.decode(words)
    }
    fn parameter(&mut self, node: Node<'_, '_>, name: &str) -> ItemResult<String> {
        let value = child(child(node, "Properties")?, "Value")?;
        let (text, state) = self.stored(value, 0, false)?;
        Ok(format!(
            "<Parameter Name=\"{}\">{}</Parameter>\n",
            escape(name),
            cell(value, None, &text, state)?
        ))
    }
    fn table(&mut self, node: Node<'_, '_>, name: &str) -> ItemResult<String> {
        let properties = child(node, "Properties")?;
        let body = child(child(properties, "Body")?, "Value")?;
        if attribute(body, "Type")? != "f32" {
            return Err(ItemError::Unsupported(
                "Only native f32 table bodies are supported".into(),
            ));
        }
        let mut dimensions = [1usize; 3];
        let mut axes = Vec::new();
        for (dimension, axis_name) in ["X", "Y", "Z"].into_iter().enumerate() {
            if let Some(axis) = optional_child(properties, axis_name)? {
                let size = integer(attribute(axis, "MaxSites")?)?;
                if size == 0 || size > MAX_CELLS {
                    return Err(fail("Invalid archive table capacity").into());
                }
                dimensions[dimension] = size;
                axes.push((dimension, axis_name, child(axis, "Value")?));
            }
        }
        let capacity = dimensions
            .into_iter()
            .try_fold(1usize, |n, size| n.checked_mul(size))
            .filter(|n| *n <= MAX_CELLS)
            .ok_or_else(|| fail("Archive table capacity exceeds the cell limit"))?;
        let mut result = format!("<Table Name=\"{}\">", escape(name));
        for (dimension, axis_name, value) in axes {
            result.push_str(&format!(
                "<{axis_name}><Cells Type=\"{}\" Unit=\"{}\">",
                escape(attribute(value, "Type")?),
                escape(value.attribute("Unit").unwrap_or(""))
            ));
            let virtual_axis = optional_child(value, "Address")?.is_none();
            if virtual_axis {
                if attribute(value, "Type")? != "enum" {
                    return Err(ItemError::Unsupported(
                        "Unsupported non-enum virtual archive axis".into(),
                    ));
                }
                if self.enumeration(value)?.values.len() != dimensions[dimension] {
                    return Err(fail("Ambiguous virtual archive axis capacity").into());
                }
                for index in 0..dimensions[dimension] {
                    let mut site = [0usize; 3];
                    site[dimension] = index;
                    let raw = self.enumeration(value)?.values[index].0;
                    result.push_str(&cell(value, Some(site), &(raw as i32).to_string(), 0)?);
                    self.count = self
                        .count
                        .checked_add(1)
                        .filter(|count| *count <= MAX_CELLS)
                        .ok_or_else(|| fail("Imported archive exceeds the cell limit"))?;
                }
            } else {
                for index in 0..dimensions[dimension] {
                    let mut site = [0usize; 3];
                    site[dimension] = index;
                    let (text, state) = self.stored(value, index, true)?;
                    result.push_str(&cell(value, Some(site), &text, state)?);
                }
            }
            result.push_str(&format!("</Cells></{axis_name}>"));
        }
        result.push_str(&format!(
            "<Body><Cells Type=\"{}\" Unit=\"{}\">",
            escape(attribute(body, "Type")?),
            escape(body.attribute("Unit").unwrap_or(""))
        ));
        for index in 0..capacity {
            let site = [
                index % dimensions[0],
                (index / dimensions[0]) % dimensions[1],
                index / (dimensions[0] * dimensions[1]),
            ];
            let (text, state) = self.stored(body, index, false)?;
            result.push_str(&cell(body, Some(site), &text, state)?);
        }
        result.push_str("</Cells></Body></Table>\n");
        // Where the table's values sit, for writing one to a running ECU.
        if let Some(offset) = optional_child(body, "Address")?
            .filter(|address| address.attribute("Base") == Some("0"))
            .and_then(|address| address.attribute("Offset"))
            .and_then(|offset| integer(offset).ok())
        {
            self.places.insert(name.to_owned(), (offset, dimensions));
        }
        Ok(result)
    }
}
fn cell(value: Node<'_, '_>, site: Option<[usize; 3]>, text: &str, state: u8) -> Result<String> {
    let site = site
        .map(|[x, y, z]| format!(" Site=\"{x},{y},{z}\""))
        .unwrap_or_default();
    let state = if state == 0 {
        String::new()
    } else {
        format!(" State=\"{state}\"")
    };
    // The container owns native metadata for axes/bodies; scalar cells declare it themselves.
    let metadata = if site.is_empty() {
        format!(
            " Type=\"{}\" Unit=\"{}\"",
            escape(attribute(value, "Type")?),
            escape(value.attribute("Unit").unwrap_or(""))
        )
    } else {
        String::new()
    };
    Ok(format!(
        "<Cell{metadata}{site}{state}>{}</Cell>",
        escape(text)
    ))
}

#[cfg(test)]
mod ecu_file_tests {
    /// One record: `Mo`, two bytes, the kind, the length, the body, and
    /// padding to four bytes.
    fn record(modifier: [u8; 2], kind: u32, body: &[u8]) -> Vec<u8> {
        let mut out = b"Mo".to_vec();
        out.extend(modifier);
        out.extend(kind.to_be_bytes());
        out.extend((body.len() as u32).to_be_bytes());
        out.extend(body);
        out.resize(out.len().next_multiple_of(4), 0);
        out
    }

    /// A tuning data file laid out as the one a real M130 gave: a name,
    /// the values in blocks each with its start address, a signature.
    fn file(blocks: &[(u32, &[u8])]) -> Vec<u8> {
        let mut inner = record([0, 0], 0x0201_0009, &[0, 0, 0x69, 0]);
        inner.extend(record([0, 0], 0x0201_0044, &[0xab; 16]));
        for (start, bytes) in blocks {
            let mut about = start.to_be_bytes().to_vec();
            about.resize(68, 0);
            let mut block = record([0, 0], 0x0201_000a, &about);
            block.extend(record([0, 0], 0x0001_0007, bytes));
            inner.extend(record([0, 0], 0x0200_000a, &block));
        }
        let mut outer = record([0, 0], 0x0003_0004, b"MoTeC.M1.User.Clone");
        outer.extend(record(
            [0, 0],
            0x0001_0007,
            &record([0, 0], 0x0200_0041, &inner),
        ));
        outer.extend(record([0, 0], 0x0001_0008, &[0; 192]));
        record([0, 0x14], 0x0200_0041, &outer)
    }

    #[test]
    fn the_values_in_an_ecus_tuning_data_file_are_one_run_from_nought() {
        // Blocks out of order come back in address order.
        let (image, firmware) =
            super::values_in_ecu_file(&file(&[(8, &[9, 9, 9, 9]), (0, &[1, 2, 3, 4, 5, 6, 7, 8])]))
                .unwrap();
        assert_eq!(image, [1, 2, 3, 4, 5, 6, 7, 8, 9, 9, 9, 9]);
        assert_eq!(firmware, "AB".repeat(16));
        // A gap between blocks, and something that is not such a file.
        assert!(
            super::values_in_ecu_file(&file(&[(0, &[1, 2, 3, 4]), (8, &[5, 6, 7, 8])])).is_err()
        );
        assert!(super::values_in_ecu_file(b"Mo not a file").is_err());
        assert!(super::values_in_ecu_file(&record([0, 0], 0x0200_0041, b"")).is_err());
    }
}
