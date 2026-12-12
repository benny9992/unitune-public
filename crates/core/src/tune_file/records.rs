//! Minimal bounded record traversal for the observed native calibration/flag container.
use crate::{Result, fail};
use std::collections::HashSet;

#[derive(Clone, Copy)]
struct Record<'a> {
    modifier: [u8; 2],
    kind: u32,
    body: &'a [u8],
    raw: &'a [u8],
}
fn records(bytes: &[u8]) -> Result<Vec<Record<'_>>> {
    let mut result = Vec::new();
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        if result.len() >= 100_000 {
            return Err(fail("Archive record count exceeds its limit"));
        }
        let header = bytes
            .get(cursor..cursor + 12)
            .ok_or_else(|| fail("Truncated archive record header"))?;
        if &header[..2] != b"Mo" {
            return Err(fail("Invalid archive record magic"));
        }
        let kind = u32::from_be_bytes(header[4..8].try_into().expect("four bytes"));
        let size = u32::from_be_bytes(header[8..12].try_into().expect("four bytes")) as usize;
        let start = cursor + 12;
        let end = start
            .checked_add(size)
            .ok_or_else(|| fail("Archive record length overflow"))?;
        let body = bytes
            .get(start..end)
            .ok_or_else(|| fail("Truncated archive record body"))?;
        result.push(Record {
            modifier: [header[2], header[3]],
            kind,
            body,
            raw: &bytes[cursor..end],
        });
        let padded = end
            .checked_add(3)
            .ok_or_else(|| fail("Archive padding overflow"))?
            & !3;
        let next = if end == bytes.len() { end } else { padded };
        if bytes
            .get(end..next)
            .is_none_or(|padding| padding.iter().any(|b| *b != 0))
        {
            return Err(fail("Invalid archive record padding"));
        }
        cursor = next;
    }
    Ok(result)
}
fn only<'a>(records: &[Record<'a>], kind: u32) -> Result<Record<'a>> {
    let mut matches = records.iter().copied().filter(|r| r.kind == kind);
    let first = matches
        .next()
        .ok_or_else(|| fail(format!("Missing archive record {kind:08x}")))?;
    if matches.next().is_some() {
        return Err(fail(format!("Ambiguous archive record {kind:08x}")));
    }
    if first.modifier != [0, 0] {
        return Err(fail(format!(
            "Unsupported modifiers on plain archive record {kind:08x}"
        )));
    }
    Ok(first)
}
fn root(bytes: &[u8], kind: u32) -> Result<Record<'_>> {
    let parsed = records(bytes)?;
    if parsed.len() != 1 {
        return Err(fail("Archive requires one complete root record"));
    }
    let value = only(&parsed, kind)?;
    if value.modifier != [0, 0] {
        return Err(fail("Unsupported archive record modifiers"));
    }
    Ok(value)
}
/// Inspect only native archive file containers, never a magic sequence found
/// inside calibration bytes. More than one package is an ambiguous tune choice.
pub(super) fn archive_package(payload: &[u8]) -> Result<Vec<u8>> {
    let archive = root(payload, 0x01000014)?;
    let mut packages = Vec::new();
    collect_packages(archive.body, &mut packages, 0)?;
    if packages.len() != 1 {
        return Err(fail(
            "Archive must contain exactly one unambiguous package file",
        ));
    }
    Ok(packages[0].to_vec())
}
fn collect_packages<'a>(bytes: &'a [u8], packages: &mut Vec<&'a [u8]>, depth: usize) -> Result<()> {
    if depth > 12 {
        return Err(fail("Archive package tree exceeds its nesting limit"));
    }
    for entry in records(bytes)? {
        if entry.modifier != [0, 0] {
            return Err(fail("Unsupported native archive container modifiers"));
        }
        match entry.kind {
            0x01000009 => {} // Unused archive/directory descriptive properties.
            0x01000004 => collect_packages(entry.body, packages, depth + 1)?,
            0x01000003 => {
                let children = records(entry.body)?;
                if children.len() != 2 {
                    return Err(fail("Unsupported native archive file entry"));
                }
                only(&children, 0x01000009)?;
                let data = only(&children, 0x00010007)?;
                root(data.body, 0x0100000e)?;
                packages.push(data.body);
            }
            0x0100000e => {
                // The original synthetic metadata fixture uses a direct package record.
                // Accepting that shape is safe only after checking every sibling.
                root(entry.raw, 0x0100000e)?;
                packages.push(entry.raw);
            }
            _ => return Err(fail("Unsupported native archive container record")),
        }
        if packages.len() > 1 {
            return Err(fail(
                "Archive contains multiple package files; choose one tune",
            ));
        }
    }
    Ok(())
}
/// The record a package keeps the values it ships with in. Seen in every
/// real archive: a name, the values laid out as a saved tune's are, and a
/// 192-byte signature, which is neither checked nor needed to read them.
const SHIPPED: u32 = 0x02000041;
const SHIPPED_NAME: &[u8] = b"MoTeC.M1.User.Clone";

/// The values inside a shipped-values record, when it is one. Anything
/// that does not look like one is simply not one: this is only ever a
/// fallback for an archive with no saved tune in it.
fn shipped_values<'a>(outer: Record<'a>) -> Option<Record<'a>> {
    let parts = records(outer.body).ok()?;
    if !parts
        .iter()
        .any(|part| part.kind == 0x00030004 && part.body == SHIPPED_NAME)
    {
        return None;
    }
    let mut payloads = parts.iter().filter(|part| part.kind == 0x00010007);
    let (Some(payload), None) = (payloads.next(), payloads.next()) else {
        return None;
    };
    let inner = records(payload.body).ok()?;
    (inner.len() == 1 && inner[0].kind == SHIPPED && inner[0].modifier == [0, 0]).then(|| inner[0])
}

/// The values in the tuning data file an ECU gives when asked for it as
/// M1 Tune asks (see `XcpLink::read_file`): one run of bytes from
/// address 0, as [`Memory::image`] gives for an archive, with the
/// firmware ID the file names. The file is the record a package keeps
/// its shipped values in, with the ECU's own values in their place.
pub(super) fn ecu_values(file: &[u8]) -> Result<(Vec<u8>, String)> {
    let parsed = records(file)?;
    let [outer] = parsed.as_slice() else {
        return Err(fail("The ECU's tuning data is not one whole record"));
    };
    let values = (outer.kind == SHIPPED)
        .then(|| shipped_values(*outer))
        .flatten()
        .ok_or_else(|| fail("The ECU's tuning data is not laid out as expected"))?;
    let inner = records(values.body)?;
    let id = only(&inner, 0x02010044)?.body;
    let firmware = id.iter().map(|b| format!("{b:02X}")).collect::<String>();
    let mut blocks = read_blocks(&inner)?;
    blocks.sort_by_key(|block| (block.base, block.start));
    let mut image = Vec::new();
    for block in &blocks {
        if block.base != 0 || block.start != image.len() {
            return Err(fail(
                "The ECU's tuning data has missing or overlapping address blocks",
            ));
        }
        image.extend(&block.bytes);
    }
    Ok((image, firmware))
}

struct Block {
    base: u8,
    start: usize,
    bytes: Vec<u8>,
    flags: Vec<u8>,
}
pub(super) struct Memory {
    blocks: Vec<Block>,
}
impl Memory {
    pub(super) fn load(
        package: &[u8],
        layers: &[Vec<u8>],
        firmware: &str,
        size: usize,
        any_count: bool,
    ) -> Result<Self> {
        if size == 0 || size > 32 * 1024 * 1024 {
            return Err(fail("Archive calibration section exceeds its size limit"));
        }
        let package = root(package, 0x0100000e)?;
        let calibration = only(&records(package.body)?, 0x0100000d)?;
        let mut candidates = Vec::new();
        // The values a package ships with, for one nobody has saved a tune
        // into yet.
        let mut shipped = Vec::new();
        for branch in records(calibration.body)?
            .into_iter()
            .filter(|r| r.kind == 0x0100000c)
        {
            if branch.modifier != [0, 0] {
                return Err(fail("Unsupported archive calibration branch modifiers"));
            }
            let wrapper = only(&records(branch.body)?, 0x01000000)?;
            let data = only(&records(wrapper.body)?, 0x01000007)?;
            let parsed = records(data.body)?;
            if parsed.len() == 1 && parsed[0].kind == 0x02000007 && parsed[0].modifier == [0, 0] {
                candidates.push(parsed[0]);
            } else if any_count
                && parsed.len() == 1
                && parsed[0].kind == SHIPPED
                && let Some(values) = shipped_values(parsed[0])
            {
                shipped.push(values);
            }
        }
        // A package as MoTeC publishes it holds no saved tune, only the
        // values it ships with. Read loosely, those are the tune.
        if candidates.is_empty() && shipped.len() == 1 {
            candidates.push(shipped[0]);
        }
        if candidates.len() != 1 {
            return Err(fail(
                "Archive has no unambiguous current calibration record",
            ));
        }
        let current = candidates[0];
        let current_records = records(current.body)?;
        // These four bytes differ between archives whose records are laid
        // out the same way in every other respect (0x69 and 0 in the stored
        // values, 0x7d and 0x31 in their flags, across three real archives
        // of two firmwares), so they read as a count, not as a format. The
        // strict reading keeps to the first values seen; with `any_count`
        // any four bytes pass, and the layout checks below still apply.
        if only(&current_records, 0x02010009)?.body.len() != 4
            || (!any_count && only(&current_records, 0x02010009)?.body != [0, 0, 0x69, 0])
        {
            return Err(fail("Unsupported archive calibration format version"));
        }
        let id = only(&current_records, 0x02010044)?.body;
        let observed_id = id.iter().map(|b| format!("{b:02X}")).collect::<String>();
        if id.len() != 16 || !observed_id.eq_ignore_ascii_case(firmware) {
            return Err(fail(
                "Archive calibration firmware identity differs from TuneConfig",
            ));
        }
        let mut blocks = read_blocks(&current_records)?;
        blocks.sort_by_key(|block| (block.base, block.start));
        let mut covered = 0usize;
        for block in &blocks {
            if block.base != 0 || block.start != covered {
                return Err(fail(
                    "Archive calibration has missing, overlapping or unsupported address blocks",
                ));
            }
            covered = covered
                .checked_add(block.bytes.len())
                .ok_or_else(|| fail("Archive calibration size overflow"))?;
        }
        if covered != size {
            return Err(fail("Archive calibration size differs from TuneConfig"));
        }
        let mut flag_files = Vec::new();
        for layer in layers {
            let parsed = records(layer)?;
            if parsed.len() == 1 && parsed[0].kind == 0x01000004 && parsed[0].modifier == [0, 0] {
                find_flags(parsed[0], &mut flag_files, 0)?;
            }
        }
        // A package nobody has saved a tune into may carry no flags; then
        // no value is flagged.
        if flag_files.is_empty() && any_count {
            for block in &mut blocks {
                block.flags = vec![0; block.bytes.len() / 4];
            }
            return Ok(Self { blocks });
        }
        if flag_files.len() != 1 {
            return Err(fail("Archive needs one unambiguous cal_flags.bin file"));
        }
        let flag_record = root(flag_files[0], 0x02000007)?;
        let flag_records = records(flag_record.body)?;
        if flag_records
            .iter()
            .filter(|r| r.kind == 0x0200000a)
            .any(|r| r.modifier != [0, 0])
        {
            return Err(fail("Unsupported archive flag block modifiers"));
        }
        if only(&flag_records, 0x02010009)?.body.len() != 4
            || (!any_count && only(&flag_records, 0x02010009)?.body != [0, 0, 0x7d, 0])
            || only(&flag_records, 0x02010044)?.body != [0; 16]
        {
            return Err(fail("Unsupported archive calibration flag format"));
        }
        let flag_blocks = read_blocks(&flag_records)?;
        if flag_blocks.len() != blocks.len() {
            return Err(fail(
                "Archive calibration flags have different address blocks",
            ));
        }
        for block in &mut blocks {
            let matches = flag_blocks
                .iter()
                .filter(|flags| {
                    flags.base == block.base
                        && flags.start == block.start
                        && flags.bytes.len() == block.bytes.len()
                })
                .collect::<Vec<_>>();
            if matches.len() != 1 {
                return Err(fail(
                    "Archive calibration flag blocks do not match current data",
                ));
            }
            block.flags = matches[0].bytes.clone();
        }
        Ok(Self { blocks })
    }
    /// The values as one run of bytes from address 0, as the ECU holds
    /// them.
    pub(super) fn image(&self) -> Vec<u8> {
        self.blocks
            .iter()
            .flat_map(|block| block.bytes.iter().copied())
            .collect()
    }
    /// Take the values from `image`, read from an ECU's memory at
    /// address 0, in place of the ones the archive was saved with. The
    /// marks kept beside each value stay as the archive has them.
    pub(super) fn overlay(&mut self, image: &[u8]) -> Result<()> {
        let size: usize = self.blocks.iter().map(|block| block.bytes.len()).sum();
        if image.len() != size {
            return Err(fail(format!(
                "The values read from the ECU are {} bytes and this tune holds {size}.",
                image.len()
            )));
        }
        let mut at = 0;
        for block in &mut self.blocks {
            let end = at + block.bytes.len();
            block.bytes.copy_from_slice(&image[at..end]);
            at = end;
        }
        Ok(())
    }
    pub(super) fn word(&self, offset: usize) -> Result<([u8; 4], u8)> {
        if !offset.is_multiple_of(4) {
            return Err(fail("Unaligned archive calibration address"));
        }
        let end = offset
            .checked_add(4)
            .ok_or_else(|| fail("Archive calibration address overflow"))?;
        let block = self
            .blocks
            .iter()
            .find(|b| b.start <= offset && end <= b.start + b.bytes.len())
            .ok_or_else(|| fail("Archive calibration address is unavailable"))?;
        let local = offset - block.start;
        let bytes = block.bytes[local..local + 4]
            .try_into()
            .expect("four bytes");
        let flag = *block
            .flags
            .get(local / 4)
            .ok_or_else(|| fail("Missing archive calibration flag"))?;
        Ok((bytes, flag))
    }
}
fn read_blocks(values: &[Record<'_>]) -> Result<Vec<Block>> {
    let mut result = Vec::new();
    let mut keys = HashSet::new();
    for value in values.iter().filter(|r| r.kind == 0x0200000a) {
        if value.modifier[0] > 63 || value.modifier[1] != 0 {
            return Err(fail("Unsupported archive calibration block group/base"));
        }
        let entries = records(value.body)?;
        let metadata = only(&entries, 0x0201000a)?;
        let data = only(&entries, 0x00010007)?;
        if entries.len() != 2
            || metadata.body.len() != 68
            || data.body.is_empty()
            || !data.body.len().is_multiple_of(4)
        {
            return Err(fail("Unsupported archive calibration block"));
        }
        let start = u32::from_be_bytes(metadata.body[..4].try_into().expect("four bytes")) as usize;
        if !start.is_multiple_of(4) || !keys.insert((value.modifier[1], start)) {
            return Err(fail("Duplicate or unaligned archive calibration block"));
        }
        result.push(Block {
            base: value.modifier[1],
            start,
            bytes: data.body.to_vec(),
            flags: Vec::new(),
        });
    }
    if result.is_empty() {
        return Err(fail("Archive has no stored calibration blocks"));
    }
    Ok(result)
}
fn find_flags<'a>(directory: Record<'a>, result: &mut Vec<&'a [u8]>, depth: usize) -> Result<()> {
    if depth > 12 {
        return Err(fail("Archive file tree exceeds its nesting limit"));
    }
    for entry in records(directory.body)? {
        if entry.kind == 0x01000004 {
            if entry.modifier != [0, 0] {
                return Err(fail("Unsupported archive nested directory"));
            }
            find_flags(entry, result, depth + 1)?;
        } else if entry.kind == 0x01000003 {
            if entry.modifier != [0, 0] {
                return Err(fail("Unsupported archive file entry modifiers"));
            }
            let children = records(entry.body)?;
            let properties = only(&children, 0x01000009)?;
            let mut name = None;
            for pair in records(properties.body)? {
                if pair.kind != 0x0100000a || pair.modifier != [0, 0] {
                    return Err(fail("Unsupported archive file properties"));
                }
                let pair = records(pair.body)?;
                if pair.len() != 2
                    || pair[0].kind != 0x00010000
                    || pair.iter().any(|r| r.modifier != [0, 0])
                {
                    return Err(fail("Invalid archive file property"));
                }
                if pair[0].body == b"name" {
                    if name.is_some() || pair[1].kind != 0x00010000 {
                        return Err(fail("Ambiguous archive filename"));
                    }
                    name = Some(pair[1].body);
                }
            }
            if name == Some(b"cal_flags.bin".as_slice()) {
                result.push(only(&children, 0x00010007)?.body);
            }
        }
    }
    Ok(())
}
