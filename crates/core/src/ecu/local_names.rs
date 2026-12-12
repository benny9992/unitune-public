//! Asking the local network who offers a named service, the way printers
//! and M1 Tune's own search do it (mDNS with DNS-SD). An M1 answers the
//! question "who offers `_motec-15._udp.local`?" with its name, its
//! address and the port it listens on; that was read from recordings of
//! M1 Tune on a cable with a real M130.
//!
//! Only what that needs is here: one question out, and the name, port and
//! address read from whatever comes back.

use std::{
    net::{Ipv6Addr, SocketAddr, SocketAddrV6, UdpSocket},
    time::{Duration, Instant},
};

/// Where every device on a cable listens for these questions.
const EVERYONE: Ipv6Addr = Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 0xfb);
const PORT: u16 = 5353;
const POINTER: u16 = 12;
const SERVICE: u16 = 33;
/// The highest adapter number asked through.
const ADAPTERS_TRIED: u32 = 64;

/// A device that answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// The name it gives itself, such as `m1-1234`.
    pub name: String,
    /// Where to reach it, with the adapter the answer came in through.
    pub address: SocketAddr,
}

/// The question "who offers `service`?", asking for the answer to be sent
/// straight back and not to everyone.
pub fn question(service: &str) -> Vec<u8> {
    // No number, no flags, one question.
    let mut out = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for part in service.split('.').filter(|part| !part.is_empty()) {
        out.push(part.len().min(63) as u8);
        out.extend(&part.as_bytes()[..part.len().min(63)]);
    }
    out.push(0);
    out.extend(POINTER.to_be_bytes());
    // The internet class, with the mark that asks for a direct answer.
    out.extend(0x8001u16.to_be_bytes());
    out
}

/// A name at `at`, and where the record goes on after it. Names may point
/// back at an earlier one to save room.
fn name(packet: &[u8], mut at: usize) -> Option<(String, usize)> {
    let mut parts: Vec<String> = Vec::new();
    let mut after = None;
    // A packet that points round in a circle is given up on.
    for _ in 0..64 {
        let length = usize::from(*packet.get(at)?);
        if length == 0 {
            return Some((parts.join("."), after.unwrap_or(at + 1)));
        }
        if length & 0xc0 == 0xc0 {
            after.get_or_insert(at + 2);
            at = ((length & 0x3f) << 8) | usize::from(*packet.get(at + 1)?);
            continue;
        }
        let part = packet.get(at + 1..at + 1 + length)?;
        parts.push(String::from_utf8_lossy(part).into_owned());
        at += 1 + length;
    }
    None
}

/// The host name and port a packet gives for `service`, when it holds an
/// answer about it.
pub fn answer(packet: &[u8], service: &str) -> Option<(String, u16)> {
    let count = |at: usize| {
        Some(usize::from(u16::from_be_bytes([
            *packet.get(at)?,
            *packet.get(at + 1)?,
        ])))
    };
    // Only answers, not other programs' questions.
    if packet.get(2)? & 0x80 == 0 {
        return None;
    }
    let mut at = 12;
    for _ in 0..count(4)? {
        at = name(packet, at)?.1 + 4;
    }
    let ending = format!(".{}", service.trim_end_matches('.')).to_ascii_lowercase();
    for _ in 0..count(6)? + count(8)? + count(10)? {
        let (owner, next) = name(packet, at)?;
        let kind = u16::from_be_bytes([*packet.get(next)?, *packet.get(next + 1)?]);
        let length = count(next + 8)?;
        let data = next + 10;
        if kind == SERVICE && owner.to_ascii_lowercase().ends_with(&ending) {
            let port = u16::from_be_bytes([*packet.get(data + 4)?, *packet.get(data + 5)?]);
            let (host, _) = name(packet, data + 6)?;
            let host = host.strip_suffix(".local").unwrap_or(&host).to_owned();
            return Some((host, port));
        }
        at = data + length;
    }
    None
}

/// Ask through every network adapter who offers `service`, and list those
/// that answer within `wait`.
pub fn find(service: &str, wait: Duration) -> Vec<Found> {
    let asked = question(service);
    let mut sockets = Vec::new();
    for adapter in 1..=ADAPTERS_TRIED {
        let Ok(socket) = UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)) else {
            continue;
        };
        if socket.set_nonblocking(true).is_err() {
            continue;
        }
        let everyone = SocketAddrV6::new(EVERYONE, PORT, 0, adapter);
        if socket.send_to(&asked, everyone).is_ok() {
            sockets.push((adapter, socket));
        }
    }
    // A device may answer everyone and not the asker. Hearing that takes
    // the port every such program shares, which another program on this
    // computer may already hold; then only direct answers are heard.
    let shared = UdpSocket::bind((Ipv6Addr::UNSPECIFIED, PORT))
        .ok()
        .filter(|socket| {
            socket.set_nonblocking(true).is_ok()
                && (1..=ADAPTERS_TRIED)
                    .filter(|adapter| socket.join_multicast_v6(&EVERYONE, *adapter).is_ok())
                    .count()
                    > 0
        });
    let until = Instant::now() + wait;
    let mut found: Vec<Found> = Vec::new();
    let mut buffer = [0u8; 4096];
    let mut asked_again = false;
    while Instant::now() < until && !sockets.is_empty() {
        let heard = sockets
            .iter()
            .map(|(adapter, socket)| (Some(*adapter), socket))
            .chain(shared.iter().map(|socket| (None, socket)));
        for (adapter, socket) in heard {
            while let Ok((length, from)) = socket.recv_from(&mut buffer) {
                let Some((name, port)) = answer(&buffer[..length], service) else {
                    continue;
                };
                let SocketAddr::V6(from) = from else {
                    continue;
                };
                let through = match from.scope_id() {
                    0 => adapter.unwrap_or(0),
                    scope => scope,
                };
                let address = SocketAddr::V6(SocketAddrV6::new(*from.ip(), port, 0, through));
                if !found.iter().any(|known| known.address == address) {
                    found.push(Found { name, address });
                }
            }
        }
        // A question can be lost; ask once more halfway through.
        if !asked_again && found.is_empty() && Instant::now() + wait / 2 > until {
            asked_again = true;
            for (adapter, socket) in &sockets {
                let _ = socket.send_to(&asked, SocketAddrV6::new(EVERYONE, PORT, 0, *adapter));
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(out: &mut Vec<u8>, name: &str) {
        for part in name.split('.') {
            out.push(part.len() as u8);
            out.extend(part.as_bytes());
        }
    }

    /// An answer laid out as a real M130's was recorded: the service's
    /// list entry, then its port and host, the host's name pointing back
    /// at the end of an earlier name.
    fn recorded_shape() -> Vec<u8> {
        let mut out = vec![0, 0, 0x84, 0, 0, 0, 0, 2, 0, 0, 0, 0];
        let service = out.len();
        labels(&mut out, "_made-up._udp.local");
        out.push(0);
        out.extend([0, 12, 0, 1, 0, 0, 0x11, 0x94]);
        let instance = b"\x0b15:1234:.:4";
        out.extend(((instance.len() + 2) as u16).to_be_bytes());
        let entry = out.len();
        out.extend(instance);
        out.extend([0xc0, service as u8]);
        // The entry's own record: priority, weight, port 5555, host.
        out.extend([0xc0, entry as u8, 0, 33, 0x80, 1, 0, 0, 0, 120]);
        let host = b"\x07m1-1234";
        out.extend(((6 + host.len() + 2) as u16).to_be_bytes());
        out.extend([0, 0, 0, 0, 0x15, 0xb3]);
        out.extend(host);
        // ".local", as the first name spelt it.
        out.extend([0xc0, (service + 14) as u8]);
        out
    }

    #[test]
    fn the_question_is_one_pointer_question_asking_for_a_direct_answer() {
        let asked = question("_motec-15._udp.local");
        assert_eq!(&asked[..12], [0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
        assert_eq!(&asked[12..22], b"\x09_motec-15");
        assert_eq!(&asked[asked.len() - 5..], [0, 0, 12, 0x80, 1]);
    }

    #[test]
    fn an_answer_gives_the_name_and_port_and_nothing_else_does() {
        let packet = recorded_shape();
        assert_eq!(
            answer(&packet, "_made-up._udp.local"),
            Some(("m1-1234".to_owned(), 5555))
        );
        // Another service, a question, and a packet cut short.
        assert_eq!(answer(&packet, "_other._udp.local"), None);
        assert_eq!(
            answer(&question("_made-up._udp.local"), "_made-up._udp.local"),
            None
        );
        for cut in 0..packet.len() {
            assert_eq!(answer(&packet[..cut], "_made-up._udp.local"), None);
        }
        // A name that points at itself is given up on, not followed forever.
        let mut circle = vec![0, 0, 0x84, 0, 0, 0, 0, 1, 0, 0, 0, 0];
        circle.extend([0xc0, 12, 0, 33, 0, 1, 0, 0, 0, 0, 0, 0]);
        assert_eq!(answer(&circle, "_made-up._udp.local"), None);
    }
}
