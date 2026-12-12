//! One classic CAN frame, and how it is written as a candump line.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    pub id: u32,
    pub extended: bool,
    pub len: u8,
    pub data: [u8; 8],
}

impl Frame {
    pub fn new(id: u32, extended: bool, payload: &[u8]) -> Self {
        let len = payload.len().min(8);
        let mut data = [0; 8];
        data[..len].copy_from_slice(&payload[..len]);
        Self {
            id,
            extended,
            len: len as u8,
            data,
        }
    }

    pub fn payload(&self) -> &[u8] {
        &self.data[..usize::from(self.len)]
    }
}

/// `(12.345678) can0 640#0BB80123` — candump's own log format (`candump
/// -l`), which unitune opens with a DBC. The time is seconds since the
/// recording started, the same seconds as the `.unilog` beside it.
pub fn candump_line(micros: u64, bus: &str, frame: &Frame, out: &mut Vec<u8>) {
    use std::io::Write;
    let id = if frame.extended {
        format!("{:08X}", frame.id & 0x1fff_ffff)
    } else {
        format!("{:03X}", frame.id & 0x7ff)
    };
    let _ = write!(
        out,
        "({}.{:06}) {bus} {id}#",
        micros / 1_000_000,
        micros % 1_000_000
    );
    for byte in frame.payload() {
        let _ = write!(out, "{byte:02X}");
    }
    out.push(b'\n');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candump_lines_match_candump() {
        let mut out = Vec::new();
        candump_line(
            12_345_678,
            "can0",
            &Frame::new(0x640, false, &[0x0b, 0xb8, 1, 0x23]),
            &mut out,
        );
        candump_line(5, "can0", &Frame::new(0x18FF_0102, true, &[]), &mut out);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "(12.345678) can0 640#0BB80123\n(0.000005) can0 18FF0102#\n"
        );
    }
}
