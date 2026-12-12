//! The measurement half of XCP on Ethernet (UDP), as an ECU's PC-side
//! partner: connect, ask for a set of memory addresses at chosen rates, and
//! receive them as a stream. Nothing here writes to the ECU's memory.
//!
//! The packet shapes follow what M1 Tune and an M130 were recorded doing:
//! a four-byte header (length, then a counter, both low byte first),
//! commands in the ECU's byte order, and data packets that start with the
//! list part, a cycle byte, the list number and the ECU's timestamp.
//!
//! In that recording the M130 has no IPv4 address at all. It answers on an
//! IPv6 address that only works on the cable it is plugged into (it starts
//! `fe80:`), so the PC has to say which of its network adapters to use.
//! When the tuner does not say, each adapter is tried.

use std::{
    collections::VecDeque,
    net::{IpAddr, Ipv6Addr, SocketAddr, SocketAddrV6, ToSocketAddrs, UdpSocket},
    time::{Duration, Instant},
};

/// The port an M1 listens on.
pub const DEFAULT_PORT: u16 = 5555;
const REPLY_WAIT: Duration = Duration::from_millis(700);
/// How often the ECU is asked something while it streams. A real M130
/// stops sending about five seconds after the last command it was sent;
/// M1 Tune asks it the time every two seconds, and so does this.
const ASK_EVERY: Duration = Duration::from_secs(2);
/// Places the ECU would not give in a read of its memory: where each
/// starts in what was read, and how many bytes long it is.
pub type Withheld = Vec<(usize, usize)>;

/// Why [`XcpLink::write_words`] stopped, and how many values it had
/// written and seen taken by then.
#[derive(Debug, Clone, PartialEq)]
pub struct Unwritten {
    pub written: usize,
    pub why: String,
}

/// The ways a piece of memory is asked for.
#[derive(Clone, Copy)]
enum Piece {
    /// MoTeC's own read: the most in one answer.
    MotecsOwn,
    /// The standard read from where the last "set address" pointed.
    Standard,
    /// The standard read that names its own address.
    Named,
}

/// The most asked for in one of MoTeC's own reads, so the answer is one
/// packet. A real M130 was seen sending 1,432 bytes in one.
const IN_ONE_ANSWER: usize = 1024;
/// The question asked to keep the stream going: what the ECU's clock says.
const WHAT_TIME: u8 = 0xdc;
const TRIES: usize = 3;
/// Bytes at the start of every data packet before its values.
pub const DATA_HEADER: usize = 8;
/// The longest stretch of memory, in values, that M1 Tune was recorded
/// asking a real M130 for in one entry.
pub const LONGEST_RUN_SEEN: usize = 63;
/// Most lines of the ECU's own text kept until someone takes them.
const MAX_SAID: usize = 500;
/// Kept under one Ethernet frame so no packet is split on the way.
const LARGEST_PACKET: usize = 1400;
/// Most notes kept about the conversation.
const MAX_NOTES: usize = 4000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XcpError {
    /// The ECU did not answer.
    Silent {
        doing: String,
    },
    /// The ECU answered no.
    Refused {
        doing: String,
        code: u8,
    },
    /// The ECU wants an unlock before it will stream.
    Locked,
    Network(String),
    /// The ECU's answer made no sense.
    Odd(String),
}

/// What an XCP error code means, in plain words.
pub fn refusal(code: u8) -> &'static str {
    match code {
        0x10 => "busy",
        0x11 => "a stream is already running",
        0x12 => "a program is running",
        0x20 => "it does not know that command",
        0x21 => "the command was malformed",
        0x22 => "a value was out of range",
        0x23 => "that memory is write protected",
        0x24 => "access denied",
        0x25 => "access is locked",
        0x26 => "page not valid",
        0x27 => "mode not valid",
        0x28 => "segment not valid",
        0x29 => "commands came in the wrong order",
        0x2a => "the stream setup is not valid",
        0x30 => "it ran out of memory for the setup",
        0x31 => "a general error",
        0x32 => "a check failed",
        _ => "an unlisted error",
    }
}

impl std::fmt::Display for XcpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Silent { doing } => write!(
                f,
                "The ECU did not answer while {doing}. Check the address, the cable, and that no other program is connected to it."
            ),
            Self::Refused { doing, code } => write!(
                f,
                "The ECU refused while {doing}: {} (code {code:#04x}).",
                refusal(*code)
            ),
            Self::Locked => write!(
                f,
                "The ECU asks for an unlock before it will send live data, and this app does not do that."
            ),
            Self::Network(message) => write!(f, "Network problem: {message}"),
            Self::Odd(message) => write!(f, "The ECU sent something unexpected: {message}"),
        }
    }
}

/// One stretch of memory to send: `words` four-byte values from `address`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub extension: u8,
    pub address: u32,
    pub words: u8,
}

/// Addresses sent together at one rate. Each inner list is one packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct List {
    /// The ECU's rate number.
    pub event: u16,
    pub packets: Vec<Vec<Entry>>,
}

/// Lay addresses out as packets. Neighbouring addresses share an entry, up
/// to `longest_run` values, and a packet holds what fits in `largest_packet`
/// bytes. The values come back in the order given.
pub fn lay_out(
    addresses: &[(u8, u32)],
    largest_packet: usize,
    longest_run: usize,
) -> Vec<Vec<Entry>> {
    let room = (largest_packet.saturating_sub(DATA_HEADER) / 4).max(1);
    let longest_run = longest_run.clamp(1, 255);
    let mut packets: Vec<Vec<Entry>> = Vec::new();
    let mut used = room;
    for &(extension, address) in addresses {
        if used == room {
            packets.push(Vec::new());
            used = 0;
        }
        let packet = packets.last_mut().expect("a packet was just started");
        match packet.last_mut() {
            Some(last)
                if last.extension == extension
                    && usize::from(last.words) < longest_run
                    && last.address.checked_add(u32::from(last.words) * 4) == Some(address) =>
            {
                last.words += 1;
            }
            _ => packet.push(Entry {
                extension,
                address,
                words: 1,
            }),
        }
        used += 1;
    }
    packets
}

/// What the ECU said about itself when it was connected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub big_endian: bool,
    pub largest_command: usize,
    pub largest_packet: usize,
    /// Longest stretch of memory one entry may cover, in values, when the
    /// ECU says.
    pub longest_run: Option<usize>,
}

/// A data packet as it arrived.
#[derive(Debug, Clone, PartialEq)]
pub struct Data {
    pub at: Instant,
    pub list: u16,
    pub packet: u8,
    pub ecu_time: u32,
    /// The values, four bytes each, as sent.
    pub values: Vec<u8>,
}

/// What one packet from the ECU is.
#[derive(Debug, Clone, PartialEq)]
pub enum Arrived {
    /// The answer to a command, good or bad.
    Answer(Vec<u8>),
    /// Lines of text the ECU sent of its own accord.
    Said(Vec<String>),
    /// Something else the ECU reported of its own accord.
    Event(Vec<u8>),
    Data {
        packet: u8,
        list: u16,
        ecu_time: u32,
        /// The values, four bytes each, as sent.
        values: Vec<u8>,
    },
    Other,
}

/// Sort a packet's body by what it is. `big_endian` is the ECU's byte
/// order, as it said when connected.
pub fn sort(body: &[u8], big_endian: bool) -> Arrived {
    match body.first() {
        None => Arrived::Other,
        Some(0xff | 0xfe) => Arrived::Answer(body.to_vec()),
        // A request to the PC. Kind 1 is text to show the person.
        Some(0xfc) if body.get(1) == Some(&0x01) => Arrived::Said(lines(&body[2..])),
        Some(0xfc | 0xfd) => Arrived::Event(body.to_vec()),
        Some(&packet) if body.len() >= DATA_HEADER => {
            let pair = [body[2], body[3]];
            Arrived::Data {
                packet,
                list: if big_endian {
                    u16::from_be_bytes(pair)
                } else {
                    u16::from_le_bytes(pair)
                },
                ecu_time: u32::from_be_bytes(body[4..8].try_into().expect("four bytes")),
                values: body[DATA_HEADER..].to_vec(),
            }
        }
        Some(_) => Arrived::Other,
    }
}

/// The lines in a block of the ECU's text.
fn lines(text: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(text)
        .split(['\r', '\n', '\0'])
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

/// What the tune itself is telling the tuner in a line of the ECU's text,
/// when the line is one of those and not the ECU's own housekeeping. A
/// recorded M130 sent
/// `2554.204 10Hz_Trigge:firmware: Engine Oil Pressure Warning: Engine Oil Pressure Warning`.
pub fn from_the_tune(line: &str) -> Option<&str> {
    let (_, said) = line.split_once("firmware:")?;
    let said = said.trim();
    // The same words twice, as the M130 sent its warning.
    let said = match said.split_once(": ") {
        Some((first, second)) if first == second => first,
        _ => said,
    };
    (!said.is_empty()).then_some(said)
}

pub struct XcpLink {
    socket: UdpSocket,
    counter: u16,
    pub limits: Limits,
    waiting: VecDeque<Data>,
    /// The conversation so far, for when it goes wrong.
    pub notes: Vec<String>,
    /// Text the ECU has sent of its own accord, oldest first, until taken.
    pub said: Vec<String>,
    streaming: bool,
    open: bool,
    /// When the ECU was last sent anything.
    asked: Instant,
    /// When the time was last asked while streaming and its answer has
    /// not come yet. That answer is nobody's: a command sent meanwhile
    /// must not take it for its own.
    owed: Option<Instant>,
}

fn hex(bytes: &[u8]) -> String {
    let shown: Vec<String> = bytes.iter().take(24).map(|b| format!("{b:02X}")).collect();
    let more = if bytes.len() > 24 { " …" } else { "" };
    format!("{}{more}", shown.join(" "))
}

/// An address as it would be typed: the shortest form [`resolve`] reads
/// back as the same address.
pub fn typed(address: &SocketAddr) -> String {
    match address {
        SocketAddr::V6(v6) if v6.port() == DEFAULT_PORT && v6.scope_id() != 0 => {
            format!("{}%{}", v6.ip(), v6.scope_id())
        }
        _ if address.port() == DEFAULT_PORT => address.ip().to_string(),
        _ => address.to_string(),
    }
}

/// Turn what was typed into an address, adding the usual port.
///
/// An M1's address is an IPv6 one such as `fe80::1234:56ff:fe78:9abc`. It
/// may carry the PC's adapter number after a percent sign
/// (`fe80::1234:56ff:fe78:9abc%12`) and a port in the bracketed form
/// (`[fe80::1234:56ff:fe78:9abc%12]:5555`).
pub fn resolve(address: &str) -> Result<SocketAddr, XcpError> {
    let address = address.trim();
    let not_one = || XcpError::Network(format!("\"{address}\" is not a network address."));
    // Already whole: `1.2.3.4:5555` or `[fe80::1%12]:5555`.
    if let Ok(whole) = address.parse::<SocketAddr>() {
        return Ok(whole);
    }
    // An address alone. Tried before looking for a port, because the last
    // part of an IPv6 address can look like one.
    let bare = address.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, DEFAULT_PORT));
    }
    if let Some((ip, adapter)) = bare.split_once('%') {
        let ip = ip.parse::<Ipv6Addr>().map_err(|_| not_one())?;
        let adapter = adapter.parse::<u32>().map_err(|_| {
            XcpError::Network(format!(
                "The part after % in \"{address}\" has to be the network adapter's number."
            ))
        })?;
        return Ok(SocketAddr::V6(SocketAddrV6::new(
            ip,
            DEFAULT_PORT,
            0,
            adapter,
        )));
    }
    let with_port = if address
        .rsplit_once(':')
        .is_some_and(|(_, port)| port.parse::<u16>().is_ok())
    {
        address.to_owned()
    } else {
        format!("{address}:{DEFAULT_PORT}")
    };
    let found: Vec<SocketAddr> = with_port
        .to_socket_addrs()
        .map(Iterator::collect)
        .unwrap_or_default();
    found
        .iter()
        .find(|found| found.is_ipv4())
        .or(found.first())
        .copied()
        .ok_or_else(not_one)
}

/// Whether an address only works on one cable, so the PC must be told
/// which adapter to send it through, and has not been.
fn needs_adapter(address: &SocketAddr) -> Option<SocketAddrV6> {
    match address {
        SocketAddr::V6(v6) if v6.scope_id() == 0 && (v6.ip().segments()[0] & 0xffc0) == 0xfe80 => {
            Some(*v6)
        }
        _ => None,
    }
}

/// A socket of the same family as the address it will talk to.
fn socket_for(address: &SocketAddr) -> std::io::Result<UdpSocket> {
    if address.is_ipv4() {
        UdpSocket::bind(("0.0.0.0", 0))
    } else {
        UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0))
    }
}

/// The highest adapter number tried when looking for the ECU's cable.
const ADAPTERS_TRIED: u32 = 64;

/// Say hello to `targets` through every network adapter and gather who
/// answers, each with the adapter it answered through.
fn hail_each_adapter(targets: &[SocketAddrV6], wait: Duration) -> Vec<SocketAddr> {
    let mut sockets = Vec::new();
    for adapter in 1..=ADAPTERS_TRIED {
        let Ok(socket) = UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)) else {
            continue;
        };
        if socket.set_nonblocking(true).is_err() {
            continue;
        }
        let mut sent = false;
        for target in targets {
            let through = SocketAddrV6::new(*target.ip(), target.port(), 0, adapter);
            sent |= socket.send_to(&frame(0, &[0xff, 0x00]), through).is_ok();
        }
        if sent {
            sockets.push((adapter, socket));
        }
    }
    let until = Instant::now() + wait;
    let mut found: Vec<SocketAddr> = Vec::new();
    let mut buffer = [0u8; 2048];
    while Instant::now() < until && !sockets.is_empty() {
        for (adapter, socket) in &sockets {
            while let Ok((length, from)) = socket.recv_from(&mut buffer) {
                if !body(&buffer[..length]).is_some_and(|body| body[0] == 0xff) {
                    continue;
                }
                // Leave the ECU as it was found.
                let _ = socket.send_to(&frame(1, &[0xfe]), from);
                let from = match from {
                    SocketAddr::V6(v6) if v6.scope_id() == 0 => {
                        SocketAddr::V6(SocketAddrV6::new(*v6.ip(), v6.port(), 0, *adapter))
                    }
                    other => other,
                };
                if !found.contains(&from) {
                    found.push(from);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    found
}

fn frame(counter: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 4);
    out.extend((body.len() as u16).to_le_bytes());
    out.extend(counter.to_le_bytes());
    out.extend(body);
    out
}

/// The body of a well-formed packet.
fn body(datagram: &[u8]) -> Option<&[u8]> {
    let length = usize::from(u16::from_le_bytes(datagram.get(..2)?.try_into().ok()?));
    (length > 0 && datagram.len() == length + 4).then(|| &datagram[4..])
}

/// Ask every ECU on the local network to answer, and list those that do.
pub fn find(port: u16, wait: Duration) -> Result<Vec<SocketAddr>, XcpError> {
    let network = |error: std::io::Error| XcpError::Network(error.to_string());
    let socket = UdpSocket::bind(("0.0.0.0", 0)).map_err(network)?;
    socket.set_broadcast(true).map_err(network)?;
    socket
        .set_read_timeout(Some(Duration::from_millis(100)))
        .map_err(network)?;
    socket
        .send_to(&frame(0, &[0xff, 0x00]), ("255.255.255.255", port))
        .map_err(network)?;
    let until = Instant::now() + wait;
    let mut found = Vec::new();
    let mut buffer = [0u8; 2048];
    while Instant::now() < until {
        if let Ok((length, from)) = socket.recv_from(&mut buffer)
            && body(&buffer[..length]).is_some_and(|body| body[0] == 0xff)
            && !found.contains(&from)
        {
            // Leave the ECU as it was found.
            let _ = socket.send_to(&frame(1, &[0xfe]), from);
            found.push(from);
        }
    }
    // An M1 has no IPv4 address. Whether it answers a hello sent to every
    // device on the cable has not been seen; it costs nothing to ask.
    let everyone = SocketAddrV6::new(Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 1), port, 0, 0);
    for answered in hail_each_adapter(&[everyone], Duration::from_millis(400)) {
        if !found.contains(&answered) {
            found.push(answered);
        }
    }
    Ok(found)
}

impl XcpLink {
    /// Connect and learn the ECU's limits. Fails with [`XcpError::Locked`]
    /// when the ECU protects its live data.
    pub fn connect(address: SocketAddr) -> Result<Self, (XcpError, Vec<String>)> {
        let network = |error: std::io::Error| (XcpError::Network(error.to_string()), Vec::new());
        let mut notes = vec![format!("Connecting to {address}")];
        // An address that only works on one cable, with no adapter named:
        // find the adapter the ECU answers through.
        let address = match needs_adapter(&address) {
            Some(bare) => match hail_each_adapter(&[bare], Duration::from_millis(1500)).first() {
                Some(found) => {
                    notes.push(format!("The ECU answered as {found}"));
                    *found
                }
                None => {
                    notes.push(
                        "No network adapter got an answer from that address; trying it as typed"
                            .to_owned(),
                    );
                    address
                }
            },
            None => address,
        };
        let socket = socket_for(&address).map_err(network)?;
        socket.connect(address).map_err(network)?;
        // Never blocks: waiting is done here, in `take`. Mixing blocking
        // reads with timeouts and non-blocking reads upsets Windows.
        socket.set_nonblocking(true).map_err(network)?;
        let mut link = Self {
            socket,
            counter: 0,
            limits: Limits {
                big_endian: true,
                largest_command: 8,
                largest_packet: 8,
                longest_run: None,
            },
            waiting: VecDeque::new(),
            notes,
            said: Vec::new(),
            streaming: false,
            asked: Instant::now(),
            owed: None,
            open: false,
        };
        let hello = match link.command(&[0xff, 0x00], "connecting") {
            Ok(hello) if hello.len() >= 8 => hello,
            Ok(hello) => {
                let error = XcpError::Odd(format!("a short hello: {}", hex(&hello)));
                return Err((error, std::mem::take(&mut link.notes)));
            }
            Err(error) => return Err((error, std::mem::take(&mut link.notes))),
        };
        link.open = true;
        let big_endian = hello[2] & 1 == 1;
        let word = |bytes: &[u8]| {
            let pair = [bytes[0], bytes[1]];
            usize::from(if big_endian {
                u16::from_be_bytes(pair)
            } else {
                u16::from_le_bytes(pair)
            })
        };
        link.limits = Limits {
            big_endian,
            largest_command: usize::from(hello[3]).max(8),
            largest_packet: word(&hello[4..6]).clamp(DATA_HEADER + 4, LARGEST_PACKET),
            longest_run: None,
        };
        link.note(format!(
            "ECU says: streaming {}, {} byte order, commands up to {} bytes, data packets up to {} bytes",
            if hello[1] & 0x04 != 0 { "available" } else { "not listed" },
            if big_endian { "big-endian" } else { "little-endian" },
            hello[3],
            word(&hello[4..6]),
        ));
        // Status says whether the live data needs unlocking first.
        if let Ok(status) = link.command(&[0xfd], "asking for status")
            && status.len() >= 3
            && status[2] & 0x04 != 0
        {
            link.close();
            return Err((XcpError::Locked, std::mem::take(&mut link.notes)));
        }
        // Optional: how long one entry may be. Not every ECU answers.
        if let Ok(sizes) = link.command(&[0xd9], "asking for entry sizes")
            && sizes.len() >= 3
            && sizes[1] > 0
        {
            let unit = usize::from(sizes[1]);
            // A recorded M130 says 255, yet M1 Tune never asked it for more
            // than 63 in one entry, so neither does unitune.
            link.limits.longest_run =
                Some((usize::from(sizes[2]) * unit / 4).clamp(1, LONGEST_RUN_SEEN));
        }
        Ok(link)
    }

    fn note(&mut self, text: String) {
        if self.notes.len() < MAX_NOTES {
            self.notes.push(text);
        }
    }

    fn put16(&self, out: &mut Vec<u8>, value: u16) {
        out.extend(if self.limits.big_endian {
            value.to_be_bytes()
        } else {
            value.to_le_bytes()
        });
    }

    fn put32(&self, out: &mut Vec<u8>, value: u32) {
        out.extend(if self.limits.big_endian {
            value.to_be_bytes()
        } else {
            value.to_le_bytes()
        });
    }

    /// Take the next packet off the wire: `Ok(Some(reply))` for an answer to
    /// a command, `Ok(None)` when it was data (queued) or nothing came.
    fn take(&mut self, wait: Duration) -> Result<Option<Vec<u8>>, XcpError> {
        /// Windows' "the operation has not finished yet".
        const STILL_PENDING: i32 = 997;
        let mut buffer = [0u8; 2048];
        let until = Instant::now() + wait;
        let length = loop {
            match self.socket.recv(&mut buffer) {
                Ok(length) => break length,
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock
                            | std::io::ErrorKind::TimedOut
                            | std::io::ErrorKind::Interrupted
                    ) || error.raw_os_error() == Some(STILL_PENDING) =>
                {
                    if Instant::now() >= until {
                        return Ok(None);
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                // Windows reports a refused UDP port on the next read.
                Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {
                    return Err(XcpError::Network(
                        "nothing is listening at that address".to_owned(),
                    ));
                }
                Err(error) => return Err(XcpError::Network(error.to_string())),
            }
        };
        let Some(body) = body(&buffer[..length]) else {
            self.note(format!(
                "Ignored a malformed packet: {}",
                hex(&buffer[..length])
            ));
            return Ok(None);
        };
        match sort(body, self.limits.big_endian) {
            Arrived::Answer(answer) => {
                // The answer to "what time is it" asked to keep the
                // stream alive. One that never came is given up on.
                if self
                    .owed
                    .take()
                    .is_some_and(|since| since.elapsed() < REPLY_WAIT)
                    && answer.first() == Some(&0xff)
                {
                    return Ok(None);
                }
                Ok(Some(answer))
            }
            Arrived::Said(lines) => {
                for line in lines {
                    self.note(format!("ECU says: {line}"));
                    if self.said.len() < MAX_SAID {
                        self.said.push(line);
                    }
                }
                Ok(None)
            }
            Arrived::Event(event) => {
                self.note(format!("ECU event: {}", hex(&event)));
                Ok(None)
            }
            Arrived::Data {
                packet,
                list,
                ecu_time,
                values,
            } => {
                self.waiting.push_back(Data {
                    at: Instant::now(),
                    packet,
                    list,
                    ecu_time,
                    values,
                });
                Ok(None)
            }
            Arrived::Other => Ok(None),
        }
    }

    /// Send a command and wait for its answer.
    fn command(&mut self, body: &[u8], doing: &str) -> Result<Vec<u8>, XcpError> {
        for attempt in 0..TRIES {
            self.counter = self.counter.wrapping_add(1);
            self.socket
                .send(&frame(self.counter, body))
                .map_err(|error| XcpError::Network(error.to_string()))?;
            self.asked = Instant::now();
            let until = Instant::now() + REPLY_WAIT;
            while let Some(left) = until.checked_duration_since(Instant::now()) {
                let Some(reply) = self.take(left)? else {
                    continue;
                };
                if reply[0] == 0xfe {
                    let code = reply.get(1).copied().unwrap_or(0);
                    self.note(format!("> {}   < refused: {}", hex(body), refusal(code)));
                    return Err(XcpError::Refused {
                        doing: doing.to_owned(),
                        code,
                    });
                }
                // Setup commands repeat by the hundred; keep the notes short.
                if !matches!(body[0], 0xe1 | 0xe2 | 0xd3) || self.notes.len() < 60 {
                    self.note(format!("> {}   < {}", hex(body), hex(&reply)));
                }
                return Ok(reply);
            }
            self.note(format!("> {}   no answer (try {})", hex(body), attempt + 1));
        }
        Err(XcpError::Silent {
            doing: doing.to_owned(),
        })
    }

    /// Tell the ECU what to send and start it. Any earlier setup is dropped.
    pub fn start(&mut self, lists: &[List]) -> Result<(), XcpError> {
        let setting = "setting up the stream";
        self.command(&[0xd6], "clearing the old stream setup")?;
        let mut body = vec![0xd5, 0x00];
        self.put16(&mut body, lists.len() as u16);
        self.command(&body, setting)?;
        for (number, list) in lists.iter().enumerate() {
            let mut body = vec![0xd4, 0x00];
            self.put16(&mut body, number as u16);
            body.push(list.packets.len() as u8);
            self.command(&body, setting)?;
        }
        for (number, list) in lists.iter().enumerate() {
            for (packet, entries) in list.packets.iter().enumerate() {
                let mut body = vec![0xd3, 0x00];
                self.put16(&mut body, number as u16);
                body.extend([packet as u8, entries.len() as u8]);
                self.command(&body, setting)?;
            }
        }
        for (number, list) in lists.iter().enumerate() {
            for (packet, entries) in list.packets.iter().enumerate() {
                let mut body = vec![0xe2, 0x00];
                self.put16(&mut body, number as u16);
                body.extend([packet as u8, 0]);
                self.command(&body, setting)?;
                for entry in entries {
                    let mut body = vec![0xe1, 0xff, entry.words, entry.extension];
                    self.put32(&mut body, entry.address);
                    self.command(&body, "naming the addresses to send")?;
                }
            }
        }
        for (number, list) in lists.iter().enumerate() {
            // Mode 0x10: each packet carries the ECU's timestamp.
            let mut body = vec![0xe0, 0x10];
            self.put16(&mut body, number as u16);
            self.put16(&mut body, list.event);
            body.extend([1, 0]);
            self.command(&body, "choosing the rates")?;
            let mut body = vec![0xde, 0x02];
            self.put16(&mut body, number as u16);
            self.command(&body, "selecting the lists")?;
        }
        self.command(&[0xdd, 0x01], "starting the stream")?;
        self.streaming = true;
        let entries: usize = lists
            .iter()
            .flat_map(|list| &list.packets)
            .map(Vec::len)
            .sum();
        self.note(format!(
            "Stream started: {} lists, {} packets a cycle, {entries} entries",
            lists.len(),
            lists.iter().map(|list| list.packets.len()).sum::<usize>(),
        ));
        Ok(())
    }

    /// Read one of the ECU's own records, as M1 Tune does on connecting:
    /// twelve bytes that say how long it is, then the rest. Only a
    /// record short enough for one answer is read. `number` is the
    /// record's, in the place of an address.
    pub fn read_record(&mut self, extension: u8, number: u32) -> Result<Vec<u8>, XcpError> {
        const DOING: &str = "reading what the ECU says it runs";
        let mut point = vec![0xf6, 0, 0, extension];
        point.extend(number.to_be_bytes());
        self.command(&point, DOING)?;
        let head = self.command(&[0xf1, 0xff, 0, 0, 0, 0, 0, 12], DOING)?;
        let length = match head.get(12..16) {
            Some(length) if head.len() == 16 => {
                u32::from_be_bytes(length.try_into().expect("four bytes")) as usize
            }
            _ => return Err(XcpError::Odd(format!("a record's start: {}", hex(&head)))),
        };
        if length > IN_ONE_ANSWER {
            return Err(XcpError::Odd(format!("a record of {length} bytes")));
        }
        let mut ask = vec![0xf1, 0xff, 0, 0];
        ask.extend((length as u32).to_be_bytes());
        let body = self.command(&ask, DOING)?;
        Ok(body.get(4..).unwrap_or_default().to_vec())
    }

    /// Read one of the ECU's files whole, as M1 Tune does when it
    /// retrieves a package: "set address" to the file's number in its
    /// extension, twelve bytes that say how long it is, then the rest in
    /// one read, which the ECU answers in as many packets as it takes
    /// (`FF`, a byte, the packet's number from nought, then the bytes).
    /// What comes back is those twelve bytes and the rest together. A
    /// file longer than `most` is not read.
    pub fn read_file(
        &mut self,
        extension: u8,
        number: u32,
        most: usize,
    ) -> Result<Vec<u8>, XcpError> {
        const DOING: &str = "reading a file from the ECU";
        let mut point = vec![0xf6, 0, 0, extension];
        point.extend(number.to_be_bytes());
        self.command(&point, DOING)?;
        let head = self.command(&[0xf1, 0xff, 0, 0, 0, 0, 0, 12], DOING)?;
        let length = match head.get(12..16) {
            Some(length) if head.len() == 16 => {
                u32::from_be_bytes(length.try_into().expect("four bytes")) as usize
            }
            _ => return Err(XcpError::Odd(format!("a file's start: {}", hex(&head)))),
        };
        if length > most {
            return Err(XcpError::Odd(format!("a file of {length} bytes")));
        }
        let mut file = head[4..].to_vec();
        let whole = file.len() + length;
        let rest = self.rest_of_a_file(&mut file, whole, length, DOING);
        if rest.is_err() {
            // Let whatever is still on its way arrive and be dropped, so
            // it is not taken for the answer to the next command.
            while let Ok(Some(_)) = self.take(Duration::from_millis(150)) {}
        }
        rest?;
        self.note(format!(
            "Read a file of {length} bytes at extension {extension:#X}, number {number}"
        ));
        Ok(file)
    }

    /// The second read of [`Self::read_file`]: everything after the
    /// first twelve bytes, gathered from as many packets as it comes in.
    fn rest_of_a_file(
        &mut self,
        file: &mut Vec<u8>,
        whole: usize,
        length: usize,
        doing: &str,
    ) -> Result<(), XcpError> {
        let mut ask = vec![0xf1, 0xff, 0, 0];
        ask.extend((length as u32).to_be_bytes());
        // The notes would hold the whole file otherwise.
        let kept = self.notes.len();
        let first = self.command(&ask, doing)?;
        self.notes.truncate(kept);
        file.extend(first.get(4..).unwrap_or_default());
        let mut packet = 0u16;
        let mut until = Instant::now() + REPLY_WAIT;
        while file.len() < whole {
            let Some(left) = until.checked_duration_since(Instant::now()) else {
                return Err(XcpError::Odd(format!(
                    "a file of {length} bytes that stopped coming after {}",
                    file.len() - 12
                )));
            };
            let Some(more) = self.take(left)? else {
                continue;
            };
            packet = packet.wrapping_add(1);
            let numbered = more
                .get(2..4)
                .map(|two| u16::from_be_bytes([two[0], two[1]]));
            if more[0] != 0xff || numbered != Some(packet) {
                return Err(XcpError::Odd(format!(
                    "a file's packet {packet}: {}",
                    hex(&more[..more.len().min(12)])
                )));
            }
            file.extend(&more[4..]);
            until = Instant::now() + REPLY_WAIT;
        }
        file.truncate(whole);
        Ok(())
    }

    /// Try each way of reading four bytes at `address` and note what the
    /// ECU says to each, for working out which reads it allows. Only
    /// reads are tried; nothing in the ECU is changed.
    pub fn try_reads(&mut self, extension: u8, address: u32) {
        const DOING: &str = "trying a read";
        let place = address.to_be_bytes();
        self.note(format!(
            "Trying each way to read 4 bytes at {address:#X}, extension {extension:#X}:"
        ));
        let mut point = vec![0xf6, 0, 0, extension];
        point.extend(place);
        // MoTeC's own read, the standard read, and the standard read that
        // names its own address. Each is noted as it is answered.
        if self.command(&point, DOING).is_ok() {
            let _ = self.command(&[0xf1, 0xff, 0, 0, 0, 0, 0, 4], DOING);
        }
        if self.command(&point, DOING).is_ok() {
            let _ = self.command(&[0xf5, 4], DOING);
        }
        let mut short = vec![0xf4, 4, 0, extension];
        short.extend(place);
        let _ = self.command(&short, DOING);
    }

    /// Read `length` bytes of the ECU's memory from `address`. Nothing in
    /// the ECU is changed by it.
    ///
    /// A real M130 gives most of its memory and refuses some places
    /// ("access denied"). So the memory is read in big pieces with the
    /// command of MoTeC's own that M1 Tune uses (`F1 FF`); a piece that
    /// is refused is read again in smaller ones with the standard command
    /// (`F5`), and what is refused of those four bytes at a time (`F4`).
    /// The places the ECU will not give come back as noughts and are
    /// listed, each as where it starts in what was read and how long.
    pub fn read_memory(
        &mut self,
        extension: u8,
        address: u32,
        length: usize,
    ) -> Result<(Vec<u8>, Withheld), XcpError> {
        let mut out = vec![0u8; length];
        let mut withheld = Withheld::new();
        // The standard read: a multiple of four, short of the longest
        // command.
        let step = (self.limits.largest_command.saturating_sub(1) & !3).clamp(4, 248);
        let mut at = 0;
        while at < length {
            let want = (length - at).min(IN_ONE_ANSWER);
            let whole = Piece::MotecsOwn;
            if !self.read_piece(whole, extension, address, at, &mut out[at..at + want])? {
                let mut inner = at;
                while inner < at + want {
                    let part = (at + want - inner).min(step);
                    let piece = &mut out[inner..inner + part];
                    if !self.read_piece(Piece::Standard, extension, address, inner, piece)? {
                        let mut word = inner;
                        while word < inner + part {
                            let size = (inner + part - word).min(4);
                            let four = &mut out[word..word + size];
                            if !self.read_piece(Piece::Named, extension, address, word, four)? {
                                match withheld.last_mut() {
                                    Some((start, long)) if *start + *long == word => *long += size,
                                    _ => withheld.push((word, size)),
                                }
                            }
                            word += size;
                        }
                    }
                    inner += part;
                }
            }
            at += want;
        }
        for (start, long) in &withheld {
            self.note(format!(
                "The ECU would not give {long} bytes at {:#X}",
                address as usize + start
            ));
        }
        Ok((out, withheld))
    }

    /// Change values in the running ECU, each checked before and after.
    /// A word is where it sits, the four bytes the ECU should hold there
    /// now, and the four to put there. First every place is read: if the
    /// ECU holds anything but what was expected, nothing is written.
    /// Then each is written and read back, stopping at the first that
    /// did not take. Nothing is saved in the ECU by it.
    pub fn write_words(
        &mut self,
        extension: u8,
        words: &[(u32, [u8; 4], [u8; 4])],
    ) -> Result<(), Unwritten> {
        let stopped = |written: usize, error: XcpError| Unwritten {
            written,
            why: error.to_string(),
        };
        let mut differing = Vec::new();
        for (address, expected, _) in words {
            let holds = self
                .read_word(extension, *address)
                .map_err(|error| stopped(0, error))?;
            if holds != *expected {
                differing.push(*address);
            }
        }
        if let Some(first) = differing.first() {
            return Err(Unwritten {
                written: 0,
                why: format!(
                    "The ECU does not hold what is open here in {} of the {} places to change (the first is at {first:#X}).",
                    differing.len(),
                    words.len()
                ),
            });
        }
        for (done, (address, _, value)) in words.iter().enumerate() {
            self.write_word(extension, *address, *value)
                .map_err(|error| stopped(done, error))?;
            let holds = self
                .read_word(extension, *address)
                .map_err(|error| stopped(done + 1, error))?;
            if holds != *value {
                return Err(Unwritten {
                    written: done,
                    why: format!(
                        "The ECU answered yes to the value at {address:#X} and still holds what it had."
                    ),
                });
            }
        }
        self.note(format!("Wrote {} values and read each back", words.len()));
        Ok(())
    }

    /// Whether `file` is laid out as the file a save hands over: a
    /// record holding one packed folder, whole.
    pub fn is_a_saved_file(file: &[u8]) -> bool {
        let length = |at: usize| {
            file.get(at..at + 4)
                .map(|four| u32::from_be_bytes(four.try_into().expect("four bytes")) as usize)
        };
        file.starts_with(b"Mo\0\0\x02\x01\0\x06")
            && length(8) == Some(file.len().saturating_sub(12))
            && file.get(12..20) == Some(b"Mo\0\x1f\x01\0\0\x04".as_slice())
            && length(20) == Some(file.len().saturating_sub(24))
            && file.get(28..34) == Some(b"\xfd7zXZ\0".as_slice())
    }

    /// How many changes the ECU counts as made and not yet saved, from
    /// MoTeC's own status command, which M1 Tune sends on every
    /// connection. What the number counts is read from recordings (21, 9
    /// and 1 with values written and not saved; 0 after a save and after
    /// the ignition had been off), not from MoTeC.
    pub fn unsaved(&mut self) -> Result<u32, XcpError> {
        let answer = self.command(&[0xf1, 0xfc, 0, 0], "asking the ECU what is not saved")?;
        match answer.get(4..8) {
            Some(count) if answer.len() == 12 => {
                Ok(u32::from_be_bytes(count.try_into().expect("four bytes")))
            }
            _ => Err(XcpError::Odd(format!("its status: {}", hex(&answer)))),
        }
    }

    /// Save in the ECU what it holds now, as M1 Tune was recorded doing
    /// it on a real M130: "set address" to the start of extension 0x20,
    /// `file` by MoTeC's own write in pieces of 1,428 bytes, a write of
    /// no bytes to end it, and the standard request to store.
    /// **This writes the ECU's permanent memory.**
    pub fn save(&mut self, file: &[u8]) -> Result<(), XcpError> {
        const DOING: &str = "saving in the ECU";
        self.command(&[0xf6, 0, 0, SAVED_FILE, 0, 0, 0, 0], DOING)?;
        for piece in file.chunks(SAVE_PIECE).chain([[].as_slice()]) {
            let mut write = vec![0xf1, 0xfe, 0, 0];
            write.extend((piece.len() as u32).to_be_bytes());
            write.extend(piece);
            // The notes would hold the whole file otherwise.
            let kept = self.notes.len();
            self.command(&write, DOING)?;
            self.notes.truncate(kept);
        }
        self.note(format!(
            "Handed the ECU a file of {} bytes at extension {SAVED_FILE:#X}",
            file.len()
        ));
        self.command(&[0xf9, 0x01, STORE_AS[0], STORE_AS[1]], DOING)?;
        Ok(())
    }

    /// Read the four bytes at `address`, by the read that names its own
    /// address: the one a real M130 answered everywhere it was asked.
    pub fn read_word(&mut self, extension: u8, address: u32) -> Result<[u8; 4], XcpError> {
        let mut four = [0u8; 4];
        if self.read_piece(Piece::Named, extension, address, 0, &mut four)? {
            Ok(four)
        } else {
            Err(XcpError::Odd(format!(
                "the ECU would not give the value at {address:#X}"
            )))
        }
    }

    /// Write four bytes at `address` in the running ECU, as M1 Tune does
    /// when a cell is changed: "set address", then MoTeC's own write.
    /// Nothing is saved in the ECU by it.
    pub fn write_word(
        &mut self,
        extension: u8,
        address: u32,
        value: [u8; 4],
    ) -> Result<(), XcpError> {
        const DOING: &str = "writing a value to the ECU";
        let mut point = vec![0xf6, 0, 0, extension];
        point.extend(address.to_be_bytes());
        self.command(&point, DOING)?;
        let mut write = vec![0xf1, 0xfe, 0, 0, 0, 0, 0, 4];
        write.extend(value);
        self.command(&write, DOING)?;
        Ok(())
    }

    /// Read into `into` from `address + at` one way. `Ok(false)` when the
    /// ECU refuses, which is an answer and not a fault.
    fn read_piece(
        &mut self,
        how: Piece,
        extension: u8,
        address: u32,
        at: usize,
        into: &mut [u8],
    ) -> Result<bool, XcpError> {
        const DOING: &str = "reading the ECU's memory";
        let place = (address + at as u32).to_be_bytes();
        let mut point = vec![0xf6, 0, 0, extension];
        point.extend(place);
        let (ask, lead) = match how {
            Piece::MotecsOwn => {
                let mut ask = vec![0xf1, 0xff, 0, 0];
                ask.extend((into.len() as u32).to_be_bytes());
                (ask, 4)
            }
            Piece::Standard => (vec![0xf5, into.len() as u8], 1),
            Piece::Named => {
                let mut ask = vec![0xf4, into.len() as u8, 0, extension];
                ask.extend(place);
                (ask, 1)
            }
        };
        let answered = match how {
            Piece::Named => self.command(&ask, DOING),
            _ => self
                .command(&point, DOING)
                .and_then(|_| self.command(&ask, DOING)),
        };
        match answered {
            Ok(reply) if reply.len() == lead + into.len() => {
                into.copy_from_slice(&reply[lead..]);
                Ok(true)
            }
            Ok(reply) => Err(XcpError::Odd(format!(
                "asked for {} bytes of memory and got {}",
                into.len(),
                reply.len().saturating_sub(lead)
            ))),
            Err(XcpError::Refused { .. }) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Wait up to `wait` for data; returns everything that has arrived.
    pub fn receive(&mut self, wait: Duration) -> Result<Vec<Data>, XcpError> {
        // Left unasked, the ECU takes the PC for gone and stops sending.
        // Its answer comes back among the data and is let pass.
        if self.streaming && self.asked.elapsed() >= ASK_EVERY {
            self.counter = self.counter.wrapping_add(1);
            self.socket
                .send(&frame(self.counter, &[WHAT_TIME]))
                .map_err(|error| XcpError::Network(error.to_string()))?;
            self.asked = Instant::now();
            self.owed = Some(self.asked);
        }
        if self.waiting.is_empty() {
            self.take(wait)?;
        }
        // Then whatever else is already here, without waiting again.
        for _ in 0..4096 {
            let before = self.waiting.len();
            self.take(Duration::ZERO)?;
            if self.waiting.len() == before {
                break;
            }
        }
        Ok(self.waiting.drain(..).collect())
    }

    /// Stop the stream and say goodbye. Errors are ignored: the ECU may
    /// already be gone.
    pub fn close(&mut self) {
        if !self.open {
            return;
        }
        self.open = false;
        if self.streaming {
            self.streaming = false;
            let _ = self.command(&[0xdd, 0x00], "stopping the stream");
        }
        let _ = self.command(&[0xfe], "disconnecting");
    }
}

impl Drop for XcpLink {
    fn drop(&mut self) {
        self.close();
    }
}

/// The address extension M1 Tune writes its file to when it saves.
pub const SAVED_FILE: u8 = 0x20;
/// Where M1 Tune reads an ECU's tuning data from, as one file.
pub const TUNING_DATA: (u8, u32) = (0x10, 0);
/// Where the same file is read back from, as M1 Tune does when it
/// retrieves a package: this extension, file number nought.
pub const KEPT_FILE: (u8, u32) = (0x22, 0);
/// The most of that file M1 Tune sent in one write.
const SAVE_PIECE: usize = 1428;
/// The number sent with the request to store. By the protocol it is the
/// sender's to choose; M1 Tune sent `4F 08` in one sitting and this in
/// another, and the ECU's status did not give either back afterwards.
const STORE_AS: [u8; 2] = [0x43, 0xaf];

/// A stand-in ECU on this computer, for trying the app with no car and for
/// tests. It speaks the same protocol, checks commands arrive in a valid
/// order, and streams whatever `memory` returns for each address.
pub mod pretend {
    use super::*;

    /// How long the stand-in goes on sending with no word from the PC.
    /// A real M130 was seen to stop after 4.9 seconds, every time.
    const GONE_AFTER: Duration = Duration::from_secs(5);
    /// Memory with this extension is refused MoTeC's own read, so the
    /// slower standard one can be tried against the stand-in.
    pub const NO_QUICK_READS: u8 = 0x7f;
    /// Memory with this extension cannot be written.
    pub const NO_WRITES: u8 = 0x7d;
    /// A write to this address (extension 0) is answered and does nothing.
    pub const DEAF_AT: u32 = 0x00de_af00;
    /// Memory with this extension has a place the stand-in will not
    /// give, as a real M130 has: the eight bytes from `HELD_BACK`.
    pub const HAS_A_GAP: u8 = 0x7e;
    pub const HELD_BACK: u32 = 0x1500;

    /// The file the stand-in holds from its last save until it is given
    /// another: laid out as a real one, with nothing inside worth
    /// unpacking.
    pub fn stand_in_file() -> Vec<u8> {
        let mut packed = b"\xfd7zXZ\0".to_vec();
        packed.extend([0u8; 26]);
        let mut inner = b"Mo\0\x1f\x01\0\0\x04".to_vec();
        inner.extend((packed.len() as u32 + 4).to_be_bytes());
        inner.extend(0u32.to_be_bytes());
        inner.extend(packed);
        let mut file = b"Mo\0\0\x02\x01\0\x06".to_vec();
        file.extend((inner.len() as u32).to_be_bytes());
        file.extend(inner);
        file
    }

    /// Whether a read of `length` bytes from `from` touches the place
    /// the stand-in will not give.
    fn held_back((extension, address): (u8, u32), length: u32) -> bool {
        extension == HAS_A_GAP && address < HELD_BACK + 8 && address + length > HELD_BACK
    }
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    /// What the stand-in sends as text when its stream starts, in the form
    /// a real M130's warnings arrive in.
    pub const STAND_IN_SAYS: &str =
        "0.000 stand_in:firmware: This is the stand-in ECU. Its readings are made up.\r\n";

    /// What a four-byte value at an address holds at a time in seconds.
    pub type Memory = Box<dyn Fn(u8, u32, f64) -> u32 + Send>;

    pub struct PretendEcu {
        pub address: SocketAddr,
        stop: Arc<AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    #[derive(Clone, Default)]
    struct Packet {
        size: usize,
        entries: Vec<Option<Entry>>,
    }

    #[derive(Clone, Default)]
    struct Listed {
        packets: Vec<Packet>,
        event: Option<u16>,
        selected: bool,
        running: bool,
        due: f64,
        cycle: u8,
    }

    impl PretendEcu {
        /// `periods` are the seconds between samples for each rate number.
        /// `locked` makes it demand an unlock, as a protected ECU would.
        pub fn start(
            memory: Memory,
            periods: Vec<f64>,
            largest_packet: u16,
            locked: bool,
        ) -> std::io::Result<Self> {
            Self::start_at(
                std::net::Ipv4Addr::LOCALHOST.into(),
                memory,
                periods,
                largest_packet,
                locked,
            )
        }

        /// The same, listening at an address of the caller's choosing: a
        /// real M1 is only ever reached at an IPv6 one.
        pub fn start_at(
            at: std::net::IpAddr,
            memory: Memory,
            periods: Vec<f64>,
            largest_packet: u16,
            locked: bool,
        ) -> std::io::Result<Self> {
            let socket = UdpSocket::bind((at, 0))?;
            socket.set_read_timeout(Some(Duration::from_millis(2)))?;
            let address = socket.local_addr()?;
            let stop = Arc::new(AtomicBool::new(false));
            let flag = Arc::clone(&stop);
            let thread = std::thread::spawn(move || {
                run(&socket, &memory, &periods, largest_packet, locked, &flag);
            });
            Ok(Self {
                address,
                stop,
                thread: Some(thread),
            })
        }
    }

    impl Drop for PretendEcu {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn run(
        socket: &UdpSocket,
        memory: &Memory,
        periods: &[f64],
        largest_packet: u16,
        locked: bool,
        stop: &AtomicBool,
    ) {
        let began = Instant::now();
        let mut client: Option<SocketAddr> = None;
        let mut asked = Instant::now();
        // Where the next read of memory starts.
        let mut reading = (0u8, 0u32);
        // What has been written over the made-up memory, a word at a time.
        let written: std::cell::RefCell<std::collections::HashMap<(u8, u32), u32>> =
            Default::default();
        let stored = |(extension, address): (u8, u32), length: usize, now: f64| {
            (0..length as u32)
                .map(|step| {
                    let at = address + step;
                    let word = written
                        .borrow()
                        .get(&(extension, at & !3))
                        .copied()
                        .unwrap_or_else(|| memory(extension, at & !3, now));
                    word.to_be_bytes()[(at & 3) as usize]
                })
                .collect::<Vec<u8>>()
        };
        // The file handed over for a save, whether it has been ended,
        // and how many values have been written since the last save.
        let mut filed: Vec<u8> = Vec::new();
        let mut file_ended = false;
        let mut unsaved = 0u32;
        // The file it was last saved with, which it gives back as a real
        // M130 does, and how far a reader has got through it.
        let mut kept: Vec<u8> = stand_in_file();
        let mut kept_at = 0usize;
        // More packets of an answer too long for one.
        let mut more: Vec<Vec<u8>> = Vec::new();
        let mut lists: Vec<Listed> = Vec::new();
        let mut pointer: Option<(usize, usize, usize)> = None;
        let mut counter = 0u16;
        let mut buffer = [0u8; 2048];
        let word = |bytes: &[u8]| usize::from(u16::from_be_bytes([bytes[0], bytes[1]]));
        while !stop.load(Ordering::Relaxed) {
            let now = began.elapsed().as_secs_f64();
            if let Ok((length, from)) = socket.recv_from(&mut buffer)
                && let Some(body) = body(&buffer[..length])
            {
                const OK: &[u8] = &[0xff];
                let sequence = vec![0xfe, 0x29];
                let range = vec![0xfe, 0x22];
                let connected = client == Some(from);
                asked = Instant::now();
                let reply: Vec<u8> = match body {
                    [0xff, _] => {
                        client = Some(from);
                        lists.clear();
                        pointer = None;
                        // As a recorded M130 answers: streaming only,
                        // high byte first, commands up to 255 bytes.
                        let mut hello = vec![0xff, 0x04, 0x81, 0xff];
                        hello.extend(largest_packet.to_be_bytes());
                        hello.extend([1, 1]);
                        hello
                    }
                    _ if !connected => sequence,
                    [0xfe] => {
                        client = None;
                        lists.clear();
                        OK.to_vec()
                    }
                    // A recorded M130 answered FF 20 00 04 00 00: nothing
                    // protected.
                    [0xfd] => vec![0xff, 0x20, if locked { 0x04 } else { 0x00 }, 0x04, 0, 0],
                    [0xd9] => vec![0xff, 4, 60, 4, 60, 0x24, 4],
                    [0xd6] => {
                        lists.clear();
                        pointer = None;
                        OK.to_vec()
                    }
                    [0xd5, _, count @ ..] if count.len() == 2 => {
                        if lists.is_empty() {
                            lists = vec![Listed::default(); word(count)];
                            OK.to_vec()
                        } else {
                            sequence
                        }
                    }
                    [0xd4, _, list @ .., count] if list.len() == 2 => {
                        match lists.get_mut(word(list)) {
                            Some(list) if list.packets.is_empty() && *count < 0xfc => {
                                list.packets = vec![Packet::default(); usize::from(*count)];
                                OK.to_vec()
                            }
                            Some(_) => sequence,
                            None => range,
                        }
                    }
                    [0xd3, _, list @ .., packet, count] if list.len() == 2 => match lists
                        .get_mut(word(list))
                        .and_then(|list| list.packets.get_mut(usize::from(*packet)))
                    {
                        Some(packet) if packet.entries.is_empty() => {
                            packet.entries = vec![None; usize::from(*count)];
                            OK.to_vec()
                        }
                        Some(_) => sequence,
                        None => range,
                    },
                    [0xe2, _, list @ .., packet, entry] if list.len() == 2 => {
                        let place = (word(list), usize::from(*packet), usize::from(*entry));
                        let exists = lists
                            .get(place.0)
                            .and_then(|list| list.packets.get(place.1))
                            .is_some_and(|packet| place.2 < packet.entries.len());
                        if exists {
                            pointer = Some(place);
                            OK.to_vec()
                        } else {
                            range
                        }
                    }
                    [0xe1, 0xff, words, extension, address @ ..] if address.len() == 4 => {
                        let slot = pointer.and_then(|(list, packet, entry)| {
                            lists
                                .get_mut(list)?
                                .packets
                                .get_mut(packet)
                                .filter(|packet| entry < packet.entries.len())
                        });
                        match slot {
                            Some(packet) if *words > 0 && *words <= 60 => {
                                let (_, _, entry) = pointer.expect("a slot has a pointer");
                                packet.entries[entry] = Some(Entry {
                                    extension: *extension,
                                    address: u32::from_be_bytes(address.try_into().unwrap()),
                                    words: *words,
                                });
                                packet.size = packet
                                    .entries
                                    .iter()
                                    .flatten()
                                    .map(|entry| usize::from(entry.words) * 4)
                                    .sum();
                                if DATA_HEADER + packet.size > usize::from(largest_packet) {
                                    vec![0xfe, 0x2a]
                                } else {
                                    pointer = pointer.map(|(a, b, c)| (a, b, c + 1));
                                    OK.to_vec()
                                }
                            }
                            Some(_) => range,
                            None => sequence,
                        }
                    }
                    [0xe0, _, rest @ ..] if rest.len() == 6 => {
                        let event = word(&rest[2..4]);
                        match lists.get_mut(word(&rest[..2])) {
                            Some(list) if event < periods.len() => {
                                list.event = Some(event as u16);
                                OK.to_vec()
                            }
                            _ => range,
                        }
                    }
                    [0xde, mode, list @ ..] if list.len() == 2 => match lists.get_mut(word(list)) {
                        Some(list)
                            if list.event.is_some()
                                && list
                                    .packets
                                    .iter()
                                    .all(|p| p.entries.iter().all(Option::is_some)) =>
                        {
                            list.selected = *mode == 2;
                            vec![0xff, 0]
                        }
                        Some(_) => vec![0xfe, 0x2a],
                        None => range,
                    },
                    [0xdd, mode] => {
                        for list in &mut lists {
                            list.running = *mode == 1 && list.selected;
                            list.due = now;
                        }
                        OK.to_vec()
                    }
                    [0xf6, _, _, extension, address @ ..] if address.len() == 4 => {
                        reading = (
                            *extension,
                            u32::from_be_bytes(address.try_into().expect("four bytes")),
                        );
                        kept_at = 0;
                        OK.to_vec()
                    }
                    // The file it was saved with, read back: a real M130
                    // holds two such files and answers so to a third.
                    [0xf1, 0xff, 0, 0, length @ ..]
                        if reading.0 == super::KEPT_FILE.0 && length.len() == 4 =>
                    {
                        let length =
                            u32::from_be_bytes(length.try_into().expect("four bytes")) as usize;
                        match kept.get(kept_at..kept_at + length) {
                            Some(bytes) if reading.1 == super::KEPT_FILE.1 => {
                                kept_at += length;
                                let mut packets =
                                    bytes.chunks(1432).enumerate().map(|(at, piece)| {
                                        let mut packet = vec![0xff, 0x04];
                                        packet.extend((at as u16).to_be_bytes());
                                        packet.extend(piece);
                                        packet
                                    });
                                let first = packets.next().unwrap_or(vec![0xff, 0x04, 0, 0]);
                                more = packets.collect();
                                first
                            }
                            _ => vec![0xfe, 0x31, 0xff, 0x16, 0xff, 0xfe],
                        }
                    }
                    // The stand-in holds no tuning data as a file, so the
                    // read of its memory is what gets tried on it.
                    [0xf1, 0xff, 0, 0, ..] if reading.0 == super::TUNING_DATA.0 => {
                        vec![0xfe, 0x31, 0xff, 0x16, 0xff, 0xfe]
                    }
                    // The file M1 Tune hands over when it saves: pieces
                    // one after another, ended by a write of no bytes.
                    [0xf1, 0xfe, 0, 0, length @ ..]
                        if reading.0 == SAVED_FILE && length.len() >= 4 =>
                    {
                        let (length, piece) = length.split_at(4);
                        let length = u32::from_be_bytes(length.try_into().expect("four bytes"));
                        if length as usize != piece.len() {
                            range
                        } else {
                            if reading.1 == 0 {
                                filed.clear();
                            }
                            filed.extend(piece);
                            reading.1 += length;
                            file_ended = piece.is_empty();
                            OK.to_vec()
                        }
                    }
                    // The request to store. Only with a whole file laid
                    // out as M1 Tune's was; a real ECU may ask for less.
                    [0xf9, 0x01, _, _] => {
                        let whole = file_ended
                            && filed.starts_with(b"Mo\0\0\x02\x01\0\x06")
                            && filed.get(8..12).is_some_and(|length| {
                                u32::from_be_bytes(length.try_into().expect("four bytes")) as usize
                                    == filed.len() - 12
                            });
                        file_ended = false;
                        if whole {
                            unsaved = 0;
                            kept.clone_from(&filed);
                            OK.to_vec()
                        } else {
                            sequence
                        }
                    }
                    // MoTeC's status: the count of changes not saved.
                    [0xf1, 0xfc, 0, 0] => {
                        let mut status = vec![0xff, 0x20, 0, 4];
                        status.extend(unsaved.to_be_bytes());
                        status.extend([0; 4]);
                        status
                    }
                    // MoTeC's own write, four bytes at a time as M1 Tune
                    // changes a cell. Refused where the stand-in is
                    // asked to refuse, and off a word's edge.
                    [0xf1, 0xfe, 0, 0, 0, 0, 0, 4, value @ ..] if value.len() == 4 => {
                        if reading.0 == NO_WRITES || reading.1 & 3 != 0 {
                            vec![0xfe, 0x24]
                        } else {
                            let value = u32::from_be_bytes(value.try_into().expect("four bytes"));
                            // One place holds on to what it had: a write
                            // there is answered and does nothing.
                            if reading != (0, DEAF_AT) {
                                written.borrow_mut().insert(reading, value);
                                unsaved += 1;
                            }
                            OK.to_vec()
                        }
                    }
                    // As a real M130: some places are not given.
                    [0xf1, 0xff, 0, 0, length @ ..]
                        if length.len() == 4
                            && held_back(
                                reading,
                                u32::from_be_bytes(length.try_into().expect("four bytes")),
                            ) =>
                    {
                        vec![0xfe, 0x24]
                    }
                    [0xf5, length] if held_back(reading, u32::from(*length)) => vec![0xfe, 0x24],
                    [0xf4, length, _, extension, address @ ..] if address.len() == 4 => {
                        let from = (
                            *extension,
                            u32::from_be_bytes(address.try_into().expect("four bytes")),
                        );
                        if held_back(from, u32::from(*length)) {
                            vec![0xfe, 0x24]
                        } else {
                            let mut answer = vec![0xff];
                            answer.extend(stored(from, usize::from(*length), now));
                            answer
                        }
                    }
                    [0xf1, 0xff, 0, 0, length @ ..]
                        if length.len() == 4 && reading.0 != NO_QUICK_READS =>
                    {
                        let length =
                            u32::from_be_bytes(length.try_into().expect("four bytes")) as usize;
                        let mut answer = vec![0xff, 0x04, 0, 0];
                        answer.extend(stored(reading, length.min(1432), now));
                        reading.1 += length as u32;
                        answer
                    }
                    [0xf5, length] => {
                        let mut answer = vec![0xff];
                        answer.extend(stored(reading, usize::from(*length), now));
                        reading.1 += u32::from(*length);
                        answer
                    }
                    [super::WHAT_TIME] => {
                        let mut time = vec![0xff, 0, 0, 0];
                        time.extend(((now * 1e4) as u32).to_be_bytes());
                        time
                    }
                    _ => vec![0xfe, 0x20],
                };
                counter = counter.wrapping_add(1);
                let _ = socket.send_to(&frame(counter, &reply), from);
                for packet in more.drain(..) {
                    let _ = socket.send_to(&frame(counter, &packet), from);
                }
                // As a real M130 does, say something in words once the
                // stream starts: here, that none of this is real.
                if connected && matches!(body, [0xdd, 1]) {
                    let mut text = vec![0xfc, 0x01];
                    text.extend(STAND_IN_SAYS.as_bytes());
                    counter = counter.wrapping_add(1);
                    let _ = socket.send_to(&frame(counter, &text), from);
                }
            }
            let Some(to) = client else {
                continue;
            };
            // As a real M130 does: unasked for this long, it takes the PC
            // for gone and stops sending until it is set up again.
            if asked.elapsed() >= GONE_AFTER {
                for list in &mut lists {
                    list.running = false;
                }
            }
            let now = began.elapsed().as_secs_f64();
            for (number, list) in lists.iter_mut().enumerate() {
                let period = list.event.map_or(1.0, |event| periods[usize::from(event)]);
                if !list.running || now < list.due {
                    continue;
                }
                list.due = (list.due + period).max(now - period);
                list.cycle = list.cycle.wrapping_add(1);
                for (index, packet) in list.packets.iter().enumerate() {
                    let mut body = vec![index as u8, list.cycle];
                    body.extend((number as u16).to_be_bytes());
                    body.extend(((now * 1e4) as u32).to_be_bytes());
                    for entry in packet.entries.iter().flatten() {
                        for step in 0..u32::from(entry.words) {
                            body.extend(
                                memory(entry.extension, entry.address + step * 4, now)
                                    .to_be_bytes(),
                            );
                        }
                    }
                    counter = counter.wrapping_add(1);
                    let _ = socket.send_to(&frame(counter, &body), to);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{pretend::PretendEcu, *};

    /// A real M130 stopped sending 4.9 seconds into every connection,
    /// because nothing was asked of it once the stream had started.
    #[test]
    fn the_stream_goes_on_past_the_time_an_unasked_ecu_would_stop() {
        let ecu = ecu(1436, false);
        let mut link = XcpLink::connect(ecu.address).unwrap();
        link.start(&[List {
            event: 2,
            packets: vec![vec![Entry {
                extension: 0,
                address: 0x1000,
                words: 1,
            }]],
        }])
        .unwrap();
        let began = Instant::now();
        let mut last = began;
        while began.elapsed() < Duration::from_millis(6500) {
            if !link.receive(Duration::from_millis(50)).unwrap().is_empty() {
                last = Instant::now();
            }
        }
        assert!(
            last.duration_since(began) > Duration::from_millis(6200),
            "the stream stopped {:?} in",
            last.duration_since(began)
        );
    }

    /// Values are changed on the connection that is streaming, so a
    /// recording shows the moment. The answer to the time asked to keep
    /// the stream alive must not be taken for a command's.
    #[test]
    fn values_are_written_while_the_stream_runs_and_it_carries_on() {
        let ecu = ecu(1436, false);
        let mut link = XcpLink::connect(ecu.address).unwrap();
        link.start(&[List {
            event: 2,
            packets: vec![vec![Entry {
                extension: 0,
                address: 0x1000,
                words: 1,
            }]],
        }])
        .unwrap();
        let had = |at: u32| at.to_be_bytes();
        let new = |at: u32, round: u32| ((at + round) as f32).to_be_bytes();
        let began = Instant::now();
        let mut round = 0u32;
        let mut packets = 0;
        // Long enough for the time to be asked more than once.
        while began.elapsed() < Duration::from_millis(4700) {
            packets += link.receive(Duration::from_millis(30)).unwrap().len();
            let words: Vec<_> = [0x6000u32, 0x6004]
                .into_iter()
                .map(|at| {
                    let now = if round == 0 {
                        had(at)
                    } else {
                        new(at, round - 1)
                    };
                    (at, now, new(at, round))
                })
                .collect();
            link.write_words(0, &words).unwrap();
            round += 1;
        }
        assert!(round > 20, "only {round} rounds of writes");
        let after = link.receive(Duration::from_millis(300)).unwrap().len();
        assert!(packets > 20 && after > 0, "{packets} packets, then {after}");
        assert_eq!(link.read_word(0, 0x6000).unwrap(), new(0x6000, round - 1));
    }

    #[test]
    fn values_are_written_only_where_the_ecu_holds_what_was_expected() {
        let ecu = ecu(1436, false);
        let mut link = XcpLink::connect(ecu.address).unwrap();
        // The stand-in's memory holds, at each address, that address.
        let had = |at: u32| at.to_be_bytes();
        let new = |at: u32| (at as f32).to_be_bytes();
        let words: Vec<_> = [0x2000u32, 0x2004, 0x2010]
            .into_iter()
            .map(|at| (at, had(at), new(at)))
            .collect();
        link.write_words(0, &words).unwrap();
        for (at, _, value) in &words {
            assert_eq!(link.read_word(0, *at).unwrap(), *value);
        }
        // Its neighbours are as they were.
        assert_eq!(link.read_word(0, 0x2008).unwrap(), had(0x2008));

        // One place not as expected: nothing at all is written.
        let wrong = [
            (0x3000, had(0x3000), new(0x3000)),
            (0x3004, [1, 2, 3, 4], new(0x3004)),
        ];
        let stopped = link.write_words(0, &wrong).unwrap_err();
        assert_eq!(stopped.written, 0);
        assert!(stopped.why.contains("1 of the 2 places"), "{}", stopped.why);
        assert_eq!(link.read_word(0, 0x3000).unwrap(), had(0x3000));

        // A place that answers yes and does not change stops the rest.
        let deaf = pretend::DEAF_AT;
        let some = [
            (0x4000, had(0x4000), new(0x4000)),
            (deaf, had(deaf), new(deaf)),
            (0x4004, had(0x4004), new(0x4004)),
        ];
        let stopped = link.write_words(0, &some).unwrap_err();
        assert_eq!(stopped.written, 1);
        assert_eq!(link.read_word(0, 0x4000).unwrap(), new(0x4000));
        assert_eq!(link.read_word(0, 0x4004).unwrap(), had(0x4004));

        // Memory that cannot be written: refused, nothing written.
        let no = pretend::NO_WRITES;
        let at = u32::from(no) << 24 | 0x5000;
        let stopped = link
            .write_words(no, &[(0x5000, at.to_be_bytes(), new(1))])
            .unwrap_err();
        assert_eq!(stopped.written, 0);
        assert!(stopped.why.contains("refused"), "{}", stopped.why);
    }

    #[test]
    fn the_file_a_save_needs_is_read_back_from_the_ecu_in_many_packets() {
        let ecu = ecu(1436, false);
        let mut link = XcpLink::connect(ecu.address).unwrap();
        // What the stand-in starts with.
        let first = link.read_file(KEPT_FILE.0, KEPT_FILE.1, 1 << 20).unwrap();
        assert_eq!(first, pretend::stand_in_file());
        // A longer one, handed over and stored, comes back the same.
        let body: Vec<u8> = (0..60_000u32).map(|at| (at * 7) as u8).collect();
        let mut file = b"Mo\0\0\x02\x01\0\x06".to_vec();
        file.extend((body.len() as u32).to_be_bytes());
        file.extend(&body);
        link.save(&file).unwrap();
        assert_eq!(
            link.read_file(KEPT_FILE.0, KEPT_FILE.1, 1 << 20).unwrap(),
            file
        );
        assert!(link.notes.iter().all(|note| note.len() < 200));
        // One too long to want, and a file the ECU does not hold.
        assert!(matches!(
            link.read_file(KEPT_FILE.0, KEPT_FILE.1, 100),
            Err(XcpError::Odd(_))
        ));
        assert!(matches!(
            link.read_file(KEPT_FILE.0, 2, 1 << 20),
            Err(XcpError::Refused { .. })
        ));
        // And the link still answers.
        assert_eq!(link.unsaved().unwrap(), 0);
    }

    #[test]
    fn a_save_hands_over_the_file_and_the_ecu_then_counts_nothing_unsaved() {
        let ecu = ecu(1436, false);
        let mut link = XcpLink::connect(ecu.address).unwrap();
        assert_eq!(link.unsaved().unwrap(), 0);
        link.write_word(0, 0x2000, [1, 2, 3, 4]).unwrap();
        link.write_word(0, 0x2004, [1, 2, 3, 4]).unwrap();
        assert_eq!(link.unsaved().unwrap(), 2);

        // A file laid out as M1 Tune's was, longer than several pieces.
        let body: Vec<u8> = (0..5000u32).map(|at| at as u8).collect();
        let mut file = b"Mo\0\0\x02\x01\0\x06".to_vec();
        file.extend((body.len() as u32).to_be_bytes());
        file.extend(&body);
        link.save(&file).unwrap();
        assert_eq!(link.unsaved().unwrap(), 0);
        // The values sent are still there, and the notes do not hold the file.
        assert_eq!(link.read_word(0, 0x2000).unwrap(), [1, 2, 3, 4]);
        assert!(link.notes.iter().all(|note| note.len() < 200));

        // A file that is not one is not stored, and the count stays.
        link.write_word(0, 0x2008, [1, 2, 3, 4]).unwrap();
        let refused = link.save(b"not a file").unwrap_err();
        assert!(matches!(refused, XcpError::Refused { .. }), "{refused}");
        assert_eq!(link.unsaved().unwrap(), 1);
    }

    #[test]
    fn memory_is_read_in_pieces_by_either_command() {
        let ecu = ecu(1436, false);
        let mut link = XcpLink::connect(ecu.address).unwrap();
        // The stand-in's memory holds, at each address, that address.
        let wanted = |extension: u8| -> Vec<u8> {
            (0x1000u32..0x1000 + 2500)
                .flat_map(|at| {
                    (u32::from(extension) << 24 | (at & !3)).to_be_bytes()[(at & 3) as usize..][..1]
                        .to_vec()
                })
                .collect()
        };
        assert_eq!(
            link.read_memory(0, 0x1000, 2500).unwrap(),
            (wanted(0), Vec::new())
        );
        // Refused the quick way, it reads the same bytes the slower way.
        let slow = pretend::NO_QUICK_READS;
        assert_eq!(
            link.read_memory(slow, 0x1000, 2500).unwrap(),
            (wanted(slow), Vec::new())
        );
        // A place the ECU will not give is left as noughts and listed;
        // everything round it is still read.
        let gap = pretend::HAS_A_GAP;
        let (read, withheld) = link.read_memory(gap, 0x1000, 2500).unwrap();
        let hole = (pretend::HELD_BACK - 0x1000) as usize;
        assert_eq!(withheld, vec![(hole, 8)]);
        let mut expected = wanted(gap);
        expected[hole..hole + 8].fill(0);
        assert_eq!(read, expected);
        assert!(
            link.notes
                .iter()
                .any(|note| note.contains("would not give 8 bytes at 0x1500"))
        );
    }

    #[test]
    fn a_found_address_is_written_as_it_would_be_typed() {
        for text in [
            "fe80::1234:56ff:fe78:9abc%12",
            "fe80::1234:56ff:fe78:9abc",
            "192.168.1.5",
            "[fe80::1234:56ff:fe78:9abc%12]:6000",
            "192.168.1.5:6000",
        ] {
            let address = resolve(text).unwrap();
            assert_eq!(typed(&address), text);
            assert_eq!(resolve(&typed(&address)).unwrap(), address);
        }
    }

    fn ecu(largest_packet: u16, locked: bool) -> PretendEcu {
        PretendEcu::start(
            Box::new(|extension, address, _| u32::from(extension) << 24 | address),
            // Far enough apart to tell on a computer with a coarse clock.
            vec![1.0, 0.2, 0.02],
            largest_packet,
            locked,
        )
        .unwrap()
    }

    #[test]
    fn the_address_an_m1_really_has_is_understood_however_it_is_typed() {
        let v6 = |text: &str| match resolve(text).unwrap() {
            SocketAddr::V6(v6) => (v6.ip().to_string(), v6.port(), v6.scope_id()),
            other => panic!("{other} is not IPv6"),
        };
        let ecu = "fe80::1234:56ff:fe78:9abc";
        assert_eq!(v6(ecu), (ecu.to_owned(), 5555, 0));
        // The last part looks like a port and is not one.
        assert_eq!(
            v6("fe80::1234:56ff:fe78:1336"),
            ("fe80::1234:56ff:fe78:1336".to_owned(), 5555, 0)
        );
        assert_eq!(v6(&format!("{ecu}%12")), (ecu.to_owned(), 5555, 12));
        assert_eq!(v6(&format!("[{ecu}%12]:5556")), (ecu.to_owned(), 5556, 12));
        assert_eq!(v6(&format!(" [{ecu}] ")), (ecu.to_owned(), 5555, 0));
        assert_eq!(
            resolve("192.168.1.9").unwrap(),
            "192.168.1.9:5555".parse().unwrap()
        );
        assert_eq!(
            resolve("192.168.1.9:6000").unwrap(),
            "192.168.1.9:6000".parse().unwrap()
        );
        assert!(resolve(&format!("{ecu}%ethernet")).is_err());
        assert!(resolve("not an address").is_err());

        // Only an address tied to one cable, with no adapter, needs a search.
        assert!(needs_adapter(&resolve(ecu).unwrap()).is_some());
        assert!(needs_adapter(&resolve(&format!("{ecu}%12")).unwrap()).is_none());
        assert!(needs_adapter(&resolve("::1").unwrap()).is_none());
        assert!(needs_adapter(&resolve("192.168.1.9").unwrap()).is_none());
    }

    #[test]
    fn packets_are_sorted_as_a_real_m130_sent_them() {
        // Its answers to hello, status and entry sizes, as recorded.
        assert_eq!(
            sort(&[0xff, 0x04, 0x81, 0xff, 0x05, 0x9c, 0x01, 0x01], true),
            Arrived::Answer(vec![0xff, 0x04, 0x81, 0xff, 0x05, 0x9c, 0x01, 0x01])
        );
        // Its text, sent when the engine was started.
        let mut text = vec![0xfc, 0x01];
        text.extend(b"2554.204 10Hz_Trigge:firmware: Engine Oil Pressure Warning: Engine Oil Pressure Warning\r\n \r\n");
        let Arrived::Said(said) = sort(&text, true) else {
            panic!("that is text");
        };
        assert_eq!(said.len(), 1);
        assert_eq!(from_the_tune(&said[0]), Some("Engine Oil Pressure Warning"));
        // Its housekeeping is text too, but not the tune talking.
        let mut text = vec![0xfc, 0x01];
        text.extend(b"2551.540 sync_isr(4855): t 125\r\nsync_isr(5350): io1 active\r\n");
        let Arrived::Said(said) = sort(&text, true) else {
            panic!("that is text");
        };
        assert_eq!(said.len(), 2);
        assert_eq!(from_the_tune(&said[0]), None);
        assert_eq!(sort(&[0xfd, 0x05], true), Arrived::Event(vec![0xfd, 0x05]));
        // A data packet: part 3 of list 2, the ECU's clock, two values.
        let data = [3, 0x10, 0, 2, 0, 0, 0x30, 0x39, 1, 2, 3, 4, 5, 6, 7, 8];
        assert_eq!(
            sort(&data, true),
            Arrived::Data {
                packet: 3,
                list: 2,
                ecu_time: 12345,
                values: vec![1, 2, 3, 4, 5, 6, 7, 8],
            }
        );
    }

    #[test]
    fn the_stand_in_says_in_words_that_it_is_one() {
        let ecu = ecu(1400, false);
        let mut link = XcpLink::connect(ecu.address).unwrap();
        link.start(&[List {
            event: 2,
            packets: vec![vec![Entry {
                extension: 0,
                address: 0x40,
                words: 1,
            }]],
        }])
        .unwrap();
        let until = Instant::now() + Duration::from_secs(2);
        while link.said.is_empty() && Instant::now() < until {
            let _ = link.receive(Duration::from_millis(20));
        }
        assert_eq!(link.said.len(), 1, "{:?}", link.notes);
        assert_eq!(
            from_the_tune(&link.said[0]),
            Some("This is the stand-in ECU. Its readings are made up.")
        );
        assert!(link.notes.iter().any(|note| note.starts_with("ECU says: ")));
        link.close();
    }

    #[test]
    fn a_packet_starts_as_m1_tune_was_recorded_sending_it() {
        // M1 Tune's first packet to the M130: 02 00 01 00 FF 00.
        assert_eq!(
            frame(1, &[0xff, 0x00]),
            [0x02, 0x00, 0x01, 0x00, 0xff, 0x00]
        );
        assert_eq!(frame(0x0b, &[0xfd])[..4], [0x01, 0x00, 0x0b, 0x00]);
    }

    #[test]
    fn an_ecu_at_an_ipv6_address_connects_and_streams() {
        let Ok(ecu) = PretendEcu::start_at(
            Ipv6Addr::LOCALHOST.into(),
            Box::new(|extension, address, _| u32::from(extension) << 24 | address),
            vec![1.0, 0.2, 0.02],
            1400,
            false,
        ) else {
            // A computer with IPv6 turned off cannot run this.
            return;
        };
        assert!(ecu.address.is_ipv6());
        let mut link = XcpLink::connect(ecu.address).unwrap();
        link.start(&[List {
            event: 2,
            packets: vec![vec![Entry {
                extension: 0,
                address: 0x40,
                words: 1,
            }]],
        }])
        .unwrap();
        let mut got = Vec::new();
        let until = Instant::now() + Duration::from_secs(2);
        while got.is_empty() && Instant::now() < until {
            got = link.receive(Duration::from_millis(50)).unwrap_or_default();
        }
        assert!(!got.is_empty(), "data arrives over IPv6");
        link.close();
    }

    #[test]
    fn addresses_are_packed_into_runs_and_packets_in_the_order_given() {
        let addresses: Vec<(u8, u32)> = [0u32, 4, 8, 16, 20, 100]
            .iter()
            .map(|address| (1, *address))
            .chain([(2, 104)])
            .collect();
        // Room for four values a packet.
        let packets = lay_out(&addresses, DATA_HEADER + 16, 255);
        let entry = |extension, address, words| Entry {
            extension,
            address,
            words,
        };
        assert_eq!(
            packets,
            [
                vec![entry(1, 0, 3), entry(1, 16, 1)],
                vec![entry(1, 20, 1), entry(1, 100, 1), entry(2, 104, 1)],
            ]
        );
        assert_eq!(
            lay_out(&addresses[..3], 1400, 2),
            [vec![entry(1, 0, 2), entry(1, 8, 1)]]
        );
        assert_eq!(resolve("192.168.1.30").unwrap().port(), DEFAULT_PORT);
        assert_eq!(resolve(" 10.0.0.2:6000 ").unwrap().port(), 6000);
        assert!(resolve("not an address at all").is_err());
    }

    #[test]
    fn a_stream_is_set_up_started_received_and_stopped() {
        let ecu = ecu(64, false);
        let mut link = XcpLink::connect(ecu.address).unwrap();
        assert!(link.limits.big_endian);
        assert_eq!(link.limits.largest_packet, 64);
        assert_eq!(link.limits.longest_run, Some(60));
        let fast: Vec<(u8, u32)> = (0..20).map(|index| (1, 0x100 + index * 4)).collect();
        let lists = [
            List {
                event: 2,
                packets: lay_out(&fast, link.limits.largest_packet, 60),
            },
            List {
                event: 1,
                packets: lay_out(&[(1, 0x40), (2, 0x8)], link.limits.largest_packet, 60),
            },
        ];
        assert_eq!(lists[0].packets.len(), 2, "14 values fit a 64-byte packet");
        link.start(&lists).unwrap();
        let began = Instant::now();
        let mut seen = std::collections::BTreeMap::new();
        while began.elapsed() < Duration::from_millis(700) {
            for data in link.receive(Duration::from_millis(50)).unwrap() {
                let expected: Vec<u8> = lists[usize::from(data.list)].packets
                    [usize::from(data.packet)]
                .iter()
                .flat_map(|entry| {
                    (0..u32::from(entry.words)).flat_map(move |step| {
                        (u32::from(entry.extension) << 24 | (entry.address + step * 4))
                            .to_be_bytes()
                    })
                })
                .collect();
                assert_eq!(data.values, expected);
                *seen.entry((data.list, data.packet)).or_insert(0usize) += 1;
            }
        }
        assert_eq!(seen.len(), 3);
        assert!(
            seen[&(0, 0)] > seen[&(1, 0)] * 2,
            "the fast list comes more often: {seen:?}"
        );
        link.close();
        std::thread::sleep(Duration::from_millis(30));
        let _ = link.receive(Duration::from_millis(10));
        assert!(
            link.receive(Duration::from_millis(60))
                .unwrap_or_default()
                .is_empty(),
            "nothing is sent after closing"
        );
    }

    #[test]
    fn a_locked_ecu_a_silent_address_and_a_refusal_each_say_what_happened() {
        let locked = ecu(1400, true);
        assert_eq!(
            XcpLink::connect(locked.address).err().map(|error| error.0),
            Some(XcpError::Locked)
        );

        // A port nothing answers on.
        let quiet = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        let (error, notes) = XcpLink::connect(quiet.local_addr().unwrap()).err().unwrap();
        assert!(notes.iter().any(|note| note.contains("no answer")));
        assert!(matches!(error, XcpError::Silent { .. }), "{error}");

        let ecu = ecu(1400, false);
        let mut link = XcpLink::connect(ecu.address).unwrap();
        let error = link
            .start(&[List {
                event: 9,
                packets: vec![vec![Entry {
                    extension: 1,
                    address: 0,
                    words: 1,
                }]],
            }])
            .unwrap_err();
        assert!(
            matches!(error, XcpError::Refused { code: 0x22, .. }),
            "{error}"
        );
        assert!(error.to_string().contains("out of range"));
    }
}
