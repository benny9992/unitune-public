use super::*;
use std::collections::{BTreeMap, BTreeSet};
const MAX_DIFFERENCES: usize = 1_000_000;

fn check_cancel(cancelled: &dyn Fn() -> bool) -> Result<()> {
    if cancelled() {
        Err(fail("Package comparison cancelled"))
    } else {
        Ok(())
    }
}
struct Differences<'a> {
    result: PackageComparison,
    count: usize,
    cancelled: &'a dyn Fn() -> bool,
}
impl Differences<'_> {
    fn claim(&mut self) -> Result<()> {
        self.count += 1;
        if self.count > MAX_DIFFERENCES {
            Err(fail("Package comparison difference budget exceeded"))
        } else {
            Ok(())
        }
    }
    fn words(
        &mut self,
        table: &str,
        part: &str,
        before: Option<&PackageValues>,
        after: Option<&PackageValues>,
        dimensions: [usize; 3],
    ) -> Result<()> {
        let plane = dimensions[0]
            .checked_mul(dimensions[1])
            .filter(|v| *v > 0)
            .ok_or_else(|| fail("Invalid package model dimensions"))?;
        if dimensions[2] == 0 {
            return Err(fail("Invalid package model dimensions"));
        }
        let a = before.map_or(&[][..], |v| v.words.as_slice());
        let b = after.map_or(&[][..], |v| v.words.as_slice());
        for i in 0..a.len().max(b.len()) {
            if i % 1024 == 0 {
                check_cancel(self.cancelled)?;
            }
            if a.get(i) != b.get(i) {
                self.claim()?;
                self.result.table_changes.push(PackageCellDifference {
                    table: table.into(),
                    part: part.into(),
                    index: i,
                    coordinates: [
                        i % dimensions[0],
                        i / dimensions[0] % dimensions[1],
                        i / plane,
                    ],
                    before: a.get(i).copied(),
                    after: b.get(i).copied(),
                });
                if part == "Body" {
                    self.result.summary.body_words += 1;
                } else {
                    self.result.summary.axis_words += 1;
                }
            }
        }
        Ok(())
    }
    fn bytes(
        &mut self,
        region: &str,
        base: u8,
        before: &[u8],
        after: &[u8],
        mask: Option<&[bool]>,
    ) -> Result<()> {
        for i in 0..before.len().max(after.len()) {
            if i % 1024 == 0 {
                check_cancel(self.cancelled)?;
            }
            if before.get(i) != after.get(i) && mask.is_none_or(|m| !m[i]) {
                self.claim()?;
                self.result.byte_changes.push(PackageByteDifference {
                    region: region.into(),
                    base,
                    offset: i,
                    before: before.get(i).copied(),
                    after: after.get(i).copied(),
                });
                if region == "flags" {
                    self.result.summary.flag_bytes += 1;
                } else {
                    self.result.summary.unmapped_bytes += 1;
                }
            }
        }
        Ok(())
    }
}
fn child_orders<'a>(
    records: &'a [PackageRecord],
    cancelled: &dyn Fn() -> bool,
) -> Result<BTreeMap<&'a str, Vec<&'a str>>> {
    let mut result: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    // Inventory is in native traversal order. Compression envelopes decorate
    // logical nodes rather than constituting additional logical children.
    for record in records.iter().filter(|r| r.role != "representation") {
        check_cancel(cancelled)?;
        if let Some((parent, _)) = record.path.rsplit_once('/') {
            result.entry(parent).or_default().push(&record.path);
        }
    }
    Ok(result)
}
pub(super) fn compare(
    before: &PackageInspection,
    after: &PackageInspection,
    cancelled: &dyn Fn() -> bool,
) -> Result<PackageComparison> {
    check_cancel(cancelled)?;
    let mut diff = Differences {
        result: PackageComparison {
            file_equal: before.sha256 == after.sha256,
            schema_changed: before.xml_sha256 != after.xml_sha256,
            summary: PackageChangeSummary::default(),
            table_changes: Vec::new(),
            parameter_changes: Vec::new(),
            record_changes: Vec::new(),
            byte_changes: Vec::new(),
            table_metadata_changes: Vec::new(),
        },
        count: 0,
        cancelled,
    };
    let params_a = before
        .parameters
        .iter()
        .map(|p| (p.name.as_str(), p))
        .collect::<BTreeMap<_, _>>();
    let params_b = after
        .parameters
        .iter()
        .map(|p| (p.name.as_str(), p))
        .collect::<BTreeMap<_, _>>();
    for name in params_a
        .keys()
        .chain(params_b.keys())
        .copied()
        .collect::<BTreeSet<_>>()
    {
        check_cancel(cancelled)?;
        let aa = params_a.get(name).copied();
        let bb = params_b.get(name).copied();
        if aa != bb {
            diff.claim()?;
            diff.result
                .parameter_changes
                .push(PackageParameterDifference {
                    name: name.into(),
                    before: aa.cloned(),
                    after: bb.cloned(),
                });
        }
    }
    let a = before
        .tables
        .iter()
        .map(|t| (t.name.as_str(), t))
        .collect::<BTreeMap<_, _>>();
    let b = after
        .tables
        .iter()
        .map(|t| (t.name.as_str(), t))
        .collect::<BTreeMap<_, _>>();
    for name in a.keys().chain(b.keys()).copied().collect::<BTreeSet<_>>() {
        check_cancel(cancelled)?;
        let aa = a.get(name).copied();
        let bb = b.get(name).copied();
        let dims = bb.or(aa).expect("union table").capacity;
        if dims.contains(&0) {
            return Err(fail("Invalid package model zero capacity"));
        }
        diff.words(name, "Body", aa.map(|t| &t.body), bb.map(|t| &t.body), dims)?;
        for axis in ["X", "Y", "Z"] {
            let x = aa.and_then(|t| t.axes.iter().find(|v| v.name == axis));
            let y = bb.and_then(|t| t.axes.iter().find(|v| v.name == axis));
            diff.words(
                name,
                axis,
                x.and_then(|a| a.values.as_ref()),
                y.and_then(|a| a.values.as_ref()),
                [y.or(x).map_or(1, |v| v.max_sites), 1, 1],
            )?;
        }
        if aa.map(|t| (&t.declaration_sha256, t.capacity))
            != bb.map(|t| (&t.declaration_sha256, t.capacity))
        {
            diff.claim()?;
            diff.result.summary.table_declarations += 1;
            diff.result.table_metadata_changes.push(name.into());
        }
    }
    let flag_bases = before
        .flags
        .iter()
        .chain(&after.flags)
        .map(|m| m.base)
        .collect::<BTreeSet<_>>();
    for base in flag_bases {
        check_cancel(cancelled)?;
        let a = before
            .flags
            .iter()
            .find(|m| m.base == base)
            .map_or(&[][..], |m| m.bytes.as_slice());
        let b = after
            .flags
            .iter()
            .find(|m| m.base == base)
            .map_or(&[][..], |m| m.bytes.as_slice());
        diff.bytes("flags", base, a, b, None)?;
    }
    let bases = before
        .calibration
        .iter()
        .chain(&after.calibration)
        .map(|m| m.base)
        .collect::<BTreeSet<_>>();
    for base in bases {
        check_cancel(cancelled)?;
        let a = before
            .calibration
            .iter()
            .find(|m| m.base == base)
            .map_or(&[][..], |m| m.bytes.as_slice());
        let b = after
            .calibration
            .iter()
            .find(|m| m.base == base)
            .map_or(&[][..], |m| m.bytes.as_slice());
        let mut mask = vec![false; a.len().max(b.len())];
        for m in [before, after] {
            for table in &m.tables {
                check_cancel(cancelled)?;
                for values in std::iter::once(&table.body)
                    .chain(table.axes.iter().filter_map(|a| a.values.as_ref()))
                {
                    if values.base == base {
                        let end = values
                            .offset
                            .checked_add(
                                values
                                    .words
                                    .len()
                                    .checked_mul(4)
                                    .ok_or_else(|| fail("Package comparison range overflow"))?,
                            )
                            .ok_or_else(|| fail("Package comparison range overflow"))?;
                        let range = mask
                            .get_mut(values.offset..end)
                            .ok_or_else(|| fail("Package model range outside memory image"))?;
                        range.fill(true);
                    }
                }
            }
        }
        diff.bytes("unmapped", base, a, b, Some(&mask))?;
    }
    let before_child_orders = child_orders(&before.records, cancelled)?;
    let after_child_orders = child_orders(&after.records, cancelled)?;
    let a = before
        .records
        .iter()
        .map(|r| (r.path.as_str(), r))
        .collect::<BTreeMap<_, _>>();
    let b = after
        .records
        .iter()
        .map(|r| (r.path.as_str(), r))
        .collect::<BTreeMap<_, _>>();
    for path in a.keys().chain(b.keys()).copied().collect::<BTreeSet<_>>() {
        check_cancel(cancelled)?;
        let aa = a.get(path).copied();
        let bb = b.get(path).copied();
        let role = bb.or(aa).expect("union record").role.as_str();
        let structural = aa.map(|r| (r.kind, r.header, r.leaf))
            != bb.map(|r| (r.kind, r.header, r.leaf))
            || before_child_orders.get(path) != after_child_orders.get(path);
        let leaf = aa.is_some_and(|r| r.leaf) || bb.is_some_and(|r| r.leaf);
        let payload = aa.map(|r| &r.sha256) != bb.map(|r| &r.sha256);
        let representation = role == "representation";
        if structural || payload && (leaf || representation) {
            diff.claim()?;
            if representation {
                diff.result.summary.representation_records += 1;
            } else {
                if structural {
                    diff.result.summary.structural_records += 1;
                }
                if leaf && payload {
                    if role == "opaque" {
                        diff.result.summary.opaque_records += 1;
                    } else if matches!(role, "metadata" | "presentation") {
                        diff.result.summary.metadata_records += 1;
                    }
                }
            }
            diff.result.record_changes.push(PackageRecordDifference {
                path: path.into(),
                role: role.into(),
                before: aa.cloned(),
                after: bb.cloned(),
            });
        }
    }
    check_cancel(cancelled)?;
    Ok(diff.result)
}
