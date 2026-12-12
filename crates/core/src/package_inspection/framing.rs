use crate::{Result, fail};
use std::{ops::Range, sync::Arc};

pub(super) const MAX_BYTES: usize = 64 * 1024 * 1024;
const MAX_TOTAL: usize = 256 * 1024 * 1024;
const MAX_RECORDS: usize = 50_000;

#[derive(Debug)]
pub(super) struct Node {
    pub kind: u32,
    pub header: [u8; 2],
    source: Arc<[u8]>,
    payload: Range<usize>,
    pub children: Option<Vec<Node>>,
    pub decoded: Option<Box<Node>>,
}
impl Node {
    pub fn bytes(&self) -> &[u8] {
        &self.source[self.payload.clone()]
    }
    pub fn logical(&self) -> &Node {
        self.decoded.as_deref().map_or(self, Node::logical)
    }
    pub fn direct(&self) -> impl Iterator<Item = &Node> {
        self.children.iter().flatten().map(Node::logical)
    }
    pub fn child(&self, kind: u32) -> Option<&Node> {
        self.direct().find(|n| n.kind == kind)
    }
}

struct ParseFailure {
    reason: String,
    fatal: bool,
}
type Parsed<T> = std::result::Result<T, ParseFailure>;
fn bad(reason: impl Into<String>) -> ParseFailure {
    ParseFailure {
        reason: reason.into(),
        fatal: false,
    }
}
fn fatal(reason: impl Into<String>) -> ParseFailure {
    ParseFailure {
        reason: reason.into(),
        fatal: true,
    }
}
struct Parser<'a> {
    records: usize,
    decoded: usize,
    cancelled: &'a dyn Fn() -> bool,
}
impl Parser<'_> {
    fn parse(
        &mut self,
        source: Arc<[u8]>,
        offset: usize,
        boundary: usize,
        depth: usize,
        parent: Option<u32>,
    ) -> Parsed<(Node, usize)> {
        if (self.cancelled)() {
            return Err(fatal("Package read cancelled"));
        }
        self.records += 1;
        if self.records > MAX_RECORDS || depth > 64 {
            return Err(fatal("Package record count/depth limit exceeded"));
        }
        let header = source
            .get(offset..offset + 12)
            .ok_or_else(|| bad("Truncated Mo record header"))?;
        if &header[..2] != b"Mo" {
            return Err(bad("Invalid Mo record signature"));
        }
        let kind = u32::from_be_bytes(header[4..8].try_into().expect("four bytes"));
        let size = u32::from_be_bytes(header[8..12].try_into().expect("four bytes")) as usize;
        let end = offset
            .checked_add(12)
            .and_then(|v| v.checked_add(size))
            .ok_or_else(|| bad("Mo record length overflow"))?;
        if end > boundary || end > source.len() {
            return Err(bad("Mo payload exceeds parent bounds"));
        }
        let bits = [header[2], header[3]];
        let allowed = matches!(bits[1], 0 | 0x1e | 0x1f)
            || bits[1] == 0x0a && matches!(kind, 0x0200003c | 0x0200000d | 0x02000043)
            || bits[1] == 0x14 && matches!(kind, 0x0200003e | 0x02000041 | 0x02000042 | 0x02000005);
        if !allowed {
            return Err(fatal(format!(
                "Unsupported Mo header selector/type {:02x}/{kind:08x}",
                bits[1]
            )));
        }
        let mut node = Node {
            kind,
            header: bits,
            source: source.clone(),
            payload: offset + 12..end,
            children: None,
            decoded: None,
        };
        if matches!(bits[1], 0x1e | 0x1f) {
            let payload = node.bytes();
            let declared = payload
                .get(..4)
                .ok_or_else(|| fatal("Truncated compressed Mo length"))?;
            let expected = u32::from_be_bytes(declared.try_into().expect("four bytes")) as usize;
            self.decoded = self
                .decoded
                .checked_add(expected)
                .ok_or_else(|| fatal("Decoded package size overflow"))?;
            if expected > MAX_BYTES || self.decoded > MAX_TOTAL {
                return Err(fatal("Decoded package expansion limit exceeded"));
            }
            let decoded = if bits[1] == 0x1e {
                crate::package_units::decode_zlib(&payload[4..])
                    .map_err(|e| fatal(e.to_string()))?
            } else {
                let (used, bytes) = crate::package_units::decode_xz(&payload[4..])
                    .map_err(|e| fatal(e.to_string()))?;
                if used != payload.len() - 4 {
                    return Err(fatal("Unbound trailing XZ bytes"));
                }
                bytes
            };
            if decoded.len() != expected {
                return Err(fatal("Decoded Mo length mismatch"));
            }
            let (inner, used) = self.parse(Arc::from(decoded), 0, expected, depth + 1, parent)?;
            if used != expected || inner.kind != kind {
                return Err(fatal("Decoded Mo record type/length mismatch"));
            }
            node.decoded = Some(Box::new(inner));
        } else if !matches!(
            kind,
            0x00010000 | 0x02010009 | 0x0201000a | 0x0201002c | 0x0201002d
        ) && !(kind == 0x00010007 && parent == Some(0x0200000a))
            && node.bytes().len() >= 12
            && node.bytes().starts_with(b"Mo")
        {
            let result = self.sequence(source, offset + 12, end, depth + 1, kind);
            match result {
                Ok(children) => node.children = Some(children),
                Err(e)
                    if e.fatal
                        || matches!(kind, 0x01000014 | 0x01000000 | 0x01000007 | 0x0200000a) =>
                {
                    return Err(e);
                }
                Err(_) => {}
            }
        }
        Ok((node, end))
    }
    fn sequence(
        &mut self,
        source: Arc<[u8]>,
        mut offset: usize,
        end: usize,
        depth: usize,
        parent: u32,
    ) -> Parsed<Vec<Node>> {
        let mut children = Vec::new();
        while offset < end {
            let (child, next) = self.parse(source.clone(), offset, end, depth, Some(parent))?;
            children.push(child);
            let aligned = if next == end { end } else { (next + 3) & !3 };
            if aligned > end || source[next..aligned].iter().any(|v| *v != 0) {
                return Err(bad("Invalid Mo child alignment padding"));
            }
            offset = aligned;
        }
        Ok(children)
    }
}
pub(super) fn parse_with(bytes: &[u8], cancelled: &dyn Fn() -> bool) -> Result<(Node, bool)> {
    if bytes.len() > MAX_BYTES {
        return Err(fail("Package input exceeds64MiB limit"));
    }
    let prefix = bytes.starts_with(&[0xff, 0xff, 0, 0]);
    let mut parser = Parser {
        records: 0,
        decoded: 0,
        cancelled,
    };
    let (root, end) = parser
        .parse(
            Arc::from(bytes),
            if prefix { 4 } else { 0 },
            bytes.len(),
            0,
            None,
        )
        .map_err(|e| fail(e.reason))?;
    if end != bytes.len() {
        return Err(fail("Unbound bytes follow package root"));
    }
    Ok((root, prefix))
}
