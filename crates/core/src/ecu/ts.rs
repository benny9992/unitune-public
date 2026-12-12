//! Live data over the TunerStudio protocol on a network socket, and a
//! stand-in ECU that speaks it.
//!
//! This is the protocol rusEFI documents in its firmware
//! (`console/binary/tunerstudio.cpp`) and its definition file: every
//! message is a two-byte length, the message, and a CRC-32 of the message.
//! The ECU's answer has the same shape and starts with a result code. Live
//! values are read by asking for stretches of one block of bytes whose
//! layout the definition file's `[OutputChannels]` section gives.
//!
//! Only a network connection is made here. A serial (USB) connection is
//! not built.

use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpStream, ToSocketAddrs},
    time::{Duration, Instant},
};

use super::{
    EcuError, EcuResult,
    live::{LiveChannel, LiveLink},
};

/// The port rusEFI's definition files name for a network connection.
pub const DEFAULT_PORT: u16 = 29001;
const CONNECT_WITHIN: Duration = Duration::from_secs(3);
const ANSWER_WITHIN: Duration = Duration::from_secs(2);
/// The ECU's "that worked" result code.
const OK: u8 = 0;
const OUT_OF_RANGE: u8 = 0x84;
const UNRECOGNISED: u8 = 0x83;
/// The longest stretch asked for when the definition file names none.
const USUAL_CHUNK: usize = 256;

/// How a value is stored in the block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stored {
    U08,
    S08,
    U16,
    S16,
    U32,
    S32,
    F32,
}

impl Stored {
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text.trim().to_ascii_uppercase().as_str() {
            "U08" => Self::U08,
            "S08" => Self::S08,
            "U16" => Self::U16,
            "S16" => Self::S16,
            "U32" => Self::U32,
            "S32" => Self::S32,
            "F32" => Self::F32,
            _ => return None,
        })
    }

    pub fn size(self) -> usize {
        match self {
            Self::U08 | Self::S08 => 1,
            Self::U16 | Self::S16 => 2,
            Self::U32 | Self::S32 | Self::F32 => 4,
        }
    }
}

/// Where one live value sits in the block and how it is shown:
/// shown value = (stored value + translate) x scale.
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub offset: usize,
    pub stored: Stored,
    /// For a flag or small number packed into a few bits: the first and
    /// last bit, counted from the lowest.
    pub bits: Option<(u32, u32)>,
    pub scale: f64,
    pub translate: f64,
}

impl Field {
    fn raw(&self, block: &[u8], big_endian: bool) -> Option<f64> {
        let bytes = block.get(self.offset..self.offset + self.stored.size())?;
        let mut word = [0u8; 4];
        if big_endian {
            word[4 - bytes.len()..].copy_from_slice(bytes);
        } else {
            word[..bytes.len()].copy_from_slice(bytes);
        }
        let whole = if big_endian {
            u32::from_be_bytes(word)
        } else {
            u32::from_le_bytes(word)
        };
        if let Some((first, last)) = self.bits {
            let width = last.checked_sub(first)? + 1;
            let mask = if width >= 32 {
                u32::MAX
            } else {
                (1u32 << width) - 1
            };
            return Some(f64::from(whole.checked_shr(first)? & mask));
        }
        Some(match self.stored {
            Stored::U08 | Stored::U16 | Stored::U32 => f64::from(whole),
            Stored::S08 => f64::from(whole as u8 as i8),
            Stored::S16 => f64::from(whole as u16 as i16),
            Stored::S32 => f64::from(whole as i32),
            Stored::F32 => f64::from(f32::from_bits(whole)),
        })
    }

    /// The value as shown, or NaN when the block is too short or the ECU
    /// holds no number there.
    pub fn shown(&self, block: &[u8], big_endian: bool) -> f32 {
        match self.raw(block, big_endian) {
            Some(raw) if raw.is_finite() => {
                if self.bits.is_some() {
                    raw as f32
                } else {
                    ((raw + self.translate) * self.scale) as f32
                }
            }
            _ => f32::NAN,
        }
    }

    /// Put a shown value into the block, as the ECU would hold it. Packed
    /// bits are left alone.
    pub fn store(&self, block: &mut [u8], big_endian: bool, shown: f64) {
        if self.bits.is_some() || self.scale == 0.0 {
            return;
        }
        let size = self.stored.size();
        let Some(bytes) = block.get_mut(self.offset..self.offset + size) else {
            return;
        };
        let raw = shown / self.scale - self.translate;
        let word: u32 = match self.stored {
            Stored::F32 => (raw as f32).to_bits(),
            Stored::U08 => u32::from(raw.round().clamp(0.0, 255.0) as u8),
            Stored::S08 => u32::from(raw.round().clamp(-128.0, 127.0) as i8 as u8),
            Stored::U16 => u32::from(raw.round().clamp(0.0, 65_535.0) as u16),
            Stored::S16 => u32::from(raw.round().clamp(-32_768.0, 32_767.0) as i16 as u16),
            Stored::U32 => raw.round().clamp(0.0, 4_294_967_295.0) as u32,
            Stored::S32 => raw.round().clamp(-2_147_483_648.0, 2_147_483_647.0) as i32 as u32,
        };
        if big_endian {
            bytes.copy_from_slice(&word.to_be_bytes()[4 - size..]);
        } else {
            bytes.copy_from_slice(&word.to_le_bytes()[..size]);
        }
    }
}

/// One part of the "send me live values" message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Piece {
    Byte(u8),
    /// Where in the block to start, as two bytes.
    Offset,
    /// How many bytes are wanted, as two bytes.
    Count,
}

/// Read a message pattern from a definition file, such as `O%2o%2c`: plain
/// characters, `\xNN` bytes, `%2o` for the offset and `%2c` for the count.
/// `None` for a pattern with anything else in it.
pub fn pattern(text: &str) -> Option<Vec<Piece>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'%' => {
                out.push(match bytes.get(at + 1..at + 3)? {
                    b"2o" => Piece::Offset,
                    b"2c" => Piece::Count,
                    _ => return None,
                });
                at += 3;
            }
            b'\\' => {
                if bytes.get(at + 1) != Some(&b'x') {
                    return None;
                }
                let digits = std::str::from_utf8(bytes.get(at + 2..at + 4)?).ok()?;
                out.push(Piece::Byte(u8::from_str_radix(digits, 16).ok()?));
                at += 4;
            }
            b'$' => return None,
            byte => {
                out.push(Piece::Byte(byte));
                at += 1;
            }
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Everything a definition file says about reaching the ECU and reading
/// its live values.
#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    /// The ECU's name for its firmware and layout.
    pub signature: String,
    /// The message that asks the ECU for its signature.
    pub hello: Vec<u8>,
    pub get: Vec<Piece>,
    /// Bytes in the whole block of live values.
    pub block_size: usize,
    /// The longest stretch to ask for in one message.
    pub chunk: usize,
    pub big_endian: bool,
    /// One per field, in the same order, then one per entry of `added`.
    pub channels: Vec<LiveChannel>,
    pub fields: Vec<Field>,
    /// Channels made by adding fields together: for each, the fields it
    /// takes (by place in `fields`) and what each counts for.
    pub added: Vec<Vec<(usize, f32)>>,
}

impl Layout {
    fn two(&self, value: usize) -> [u8; 2] {
        let value = value as u16;
        if self.big_endian {
            value.to_be_bytes()
        } else {
            value.to_le_bytes()
        }
    }

    fn ask(&self, offset: usize, count: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for piece in &self.get {
            match piece {
                Piece::Byte(byte) => out.push(*byte),
                Piece::Offset => out.extend(self.two(offset)),
                Piece::Count => out.extend(self.two(count)),
            }
        }
        out
    }

    /// The offset and count a "send me live values" message asks for, or
    /// `None` when the message is something else.
    fn asked(&self, message: &[u8]) -> Option<(usize, usize)> {
        let read = |bytes: &[u8]| {
            let pair = [bytes[0], bytes[1]];
            usize::from(if self.big_endian {
                u16::from_be_bytes(pair)
            } else {
                u16::from_le_bytes(pair)
            })
        };
        let (mut at, mut offset, mut count) = (0, 0, self.block_size);
        for piece in &self.get {
            match piece {
                Piece::Byte(byte) => {
                    if message.get(at) != Some(byte) {
                        return None;
                    }
                    at += 1;
                }
                Piece::Offset => {
                    offset = read(message.get(at..at + 2)?);
                    at += 2;
                }
                Piece::Count => {
                    count = read(message.get(at..at + 2)?);
                    at += 2;
                }
            }
        }
        (at == message.len()).then_some((offset, count))
    }
}

fn crc(bytes: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(bytes);
    crc.sum()
}

/// A message wrapped for sending: length, message, CRC-32.
fn wrap(message: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(message.len() + 6);
    out.extend((message.len() as u16).to_be_bytes());
    out.extend(message);
    out.extend(crc(message).to_be_bytes());
    out
}

fn hex(bytes: &[u8]) -> String {
    let shown: Vec<String> = bytes.iter().take(24).map(|b| format!("{b:02X}")).collect();
    let more = if bytes.len() > 24 { " …" } else { "" };
    format!("{}{more}", shown.join(" "))
}

fn text(bytes: &[u8]) -> String {
    bytes
        .iter()
        .take_while(|byte| **byte != 0)
        .map(|byte| char::from(*byte))
        .collect::<String>()
        .trim()
        .to_owned()
}

pub fn resolve(address: &str) -> Result<SocketAddr, String> {
    let address = address.trim();
    let with_port = if address
        .rsplit_once(':')
        .is_some_and(|(_, port)| port.parse::<u16>().is_ok())
    {
        address.to_owned()
    } else {
        format!("{address}:{DEFAULT_PORT}")
    };
    with_port
        .to_socket_addrs()
        .ok()
        .and_then(|mut found| found.find(SocketAddr::is_ipv4))
        .ok_or_else(|| format!("\"{address}\" is not a network address."))
}

/// Read from a socket that never blocks until `inbox` holds `want` bytes.
fn fill(
    stream: &mut TcpStream,
    inbox: &mut Vec<u8>,
    want: usize,
    until: Instant,
    keep_going: &dyn Fn() -> bool,
) -> Result<(), String> {
    let mut buffer = [0u8; 4096];
    while inbox.len() < want {
        match stream.read(&mut buffer) {
            Ok(0) => return Err("The ECU closed the connection.".to_owned()),
            Ok(count) => inbox.extend(&buffer[..count]),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if Instant::now() >= until || !keep_going() {
                    return Err("The ECU did not answer.".to_owned());
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(format!("The connection failed: {error}.")),
        }
    }
    Ok(())
}

fn send(stream: &mut TcpStream, bytes: &[u8], until: Instant) -> Result<(), String> {
    let mut sent = 0;
    while sent < bytes.len() {
        match stream.write(&bytes[sent..]) {
            Ok(0) => return Err("The ECU closed the connection.".to_owned()),
            Ok(count) => sent += count,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if Instant::now() >= until {
                    return Err("The ECU is not taking messages.".to_owned());
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(format!("The connection failed: {error}.")),
        }
    }
    Ok(())
}

/// Take one whole wrapped message out of `inbox`, reading more as needed.
/// Returns the message without its length and CRC.
fn unwrap(
    stream: &mut TcpStream,
    inbox: &mut Vec<u8>,
    until: Instant,
    keep_going: &dyn Fn() -> bool,
) -> Result<Vec<u8>, String> {
    fill(stream, inbox, 2, until, keep_going)?;
    let length = usize::from(u16::from_be_bytes([inbox[0], inbox[1]]));
    if length == 0 {
        return Err("The ECU sent an empty message.".to_owned());
    }
    fill(stream, inbox, length + 6, until, keep_going)?;
    let message = inbox[2..2 + length].to_vec();
    let sum = u32::from_be_bytes([
        inbox[2 + length],
        inbox[3 + length],
        inbox[4 + length],
        inbox[5 + length],
    ]);
    inbox.drain(..length + 6);
    if sum != crc(&message) {
        return Err("A message from the ECU was damaged on the way.".to_owned());
    }
    Ok(message)
}

/// A running connection that asks for the block of live values at a
/// steady rate.
pub struct TsLink {
    stream: TcpStream,
    layout: Layout,
    inbox: Vec<u8>,
    block: Vec<u8>,
    values: Vec<f32>,
    began: Instant,
    due: Instant,
    every: Duration,
    closed: bool,
}

impl TsLink {
    /// Connect, ask the ECU what it is and read the block once. `notes`
    /// receives the conversation, whether or not it worked. `same_layout`
    /// says whether the ECU's signature is one this layout describes.
    pub fn connect(
        address: &str,
        layout: Layout,
        rate_hz: f64,
        same_layout: &dyn Fn(&str) -> bool,
        notes: &mut Vec<String>,
    ) -> EcuResult<Self> {
        let failed = |notes: &mut Vec<String>, why: String| {
            notes.push(why.clone());
            EcuError::unavailable(why)
        };
        let address = resolve(address).map_err(|why| failed(notes, why))?;
        notes.push(format!("Connecting to {address}."));
        let stream = TcpStream::connect_timeout(&address, CONNECT_WITHIN).map_err(|error| {
            failed(
                notes,
                format!("Nothing answered at {address}: {error}. Check the address and that the ECU is on."),
            )
        })?;
        let _ = stream.set_nodelay(true);
        stream
            .set_nonblocking(true)
            .map_err(|error| failed(notes, format!("The connection failed: {error}.")))?;
        let rate = if rate_hz.is_finite() && rate_hz > 0.0 {
            rate_hz
        } else {
            10.0
        };
        let mut link = Self {
            stream,
            block: vec![0; layout.block_size],
            values: Vec::with_capacity(layout.fields.len()),
            layout,
            inbox: Vec::new(),
            began: Instant::now(),
            due: Instant::now(),
            every: Duration::from_secs_f64(1.0 / rate),
            closed: false,
        };
        let hello = link.layout.hello.clone();
        notes.push(format!("Asked what it is: {}", hex(&wrap(&hello))));
        let answer = link.exchange(&hello).map_err(|why| failed(notes, why))?;
        let signature = text(&answer);
        notes.push(format!("It answered: \"{signature}\""));
        if !same_layout(&signature) {
            return Err(failed(
                notes,
                format!(
                    "The ECU is \"{signature}\" but the definition file is for \"{}\". Use the definition file that goes with this ECU's firmware.",
                    link.layout.signature.trim()
                ),
            ));
        }
        if signature.trim() != link.layout.signature.trim() {
            notes.push(
                "The definition file is from a build on a different day with the same layout."
                    .to_owned(),
            );
        }
        link.refresh().map_err(|why| failed(notes, why))?;
        notes.push(format!(
            "Read {} bytes of live values holding {} channels, {} bytes at a time.",
            link.layout.block_size,
            link.layout.fields.len(),
            link.layout.chunk
        ));
        link.began = Instant::now();
        link.due = link.began;
        Ok(link)
    }

    /// Send one message and return the ECU's answer without its result
    /// code.
    fn exchange(&mut self, message: &[u8]) -> Result<Vec<u8>, String> {
        let until = Instant::now() + ANSWER_WITHIN;
        self.inbox.clear();
        send(&mut self.stream, &wrap(message), until)?;
        let answer = unwrap(&mut self.stream, &mut self.inbox, until, &|| true)?;
        match answer.split_first() {
            Some((&OK, rest)) => Ok(rest.to_vec()),
            Some((&OUT_OF_RANGE, _)) => Err(
                "The ECU says the live values asked for are outside what it has. The definition file may be for different firmware."
                    .to_owned(),
            ),
            Some((code, _)) => Err(format!("The ECU refused with code {code:#04X}.")),
            None => Err("The ECU sent an empty message.".to_owned()),
        }
    }

    /// Read the whole block, a stretch at a time.
    fn refresh(&mut self) -> Result<(), String> {
        let mut offset = 0;
        while offset < self.layout.block_size {
            let count = self.layout.chunk.min(self.layout.block_size - offset);
            let ask = self.layout.ask(offset, count);
            let answer = self.exchange(&ask)?;
            if answer.len() != count {
                return Err(format!(
                    "The ECU sent {} bytes of live values where {count} were asked for.",
                    answer.len()
                ));
            }
            self.block[offset..offset + count].copy_from_slice(&answer);
            offset += count;
        }
        Ok(())
    }
}

impl LiveLink for TsLink {
    fn channels(&self) -> &[LiveChannel] {
        &self.layout.channels
    }

    fn read(&mut self, wait: Duration, sink: &mut dyn FnMut(f64, usize, &[f32])) -> EcuResult<()> {
        if self.closed {
            return Err(EcuError::unavailable("The connection is closed."));
        }
        let until = Instant::now() + wait;
        loop {
            let now = Instant::now();
            if now >= self.due {
                self.refresh().map_err(EcuError::unavailable)?;
                let seconds = Instant::now()
                    .saturating_duration_since(self.began)
                    .as_secs_f64();
                self.values.clear();
                for field in &self.layout.fields {
                    self.values
                        .push(field.shown(&self.block, self.layout.big_endian));
                }
                for parts in &self.layout.added {
                    let sum = parts
                        .iter()
                        .map(|(field, counts)| self.values[*field] * counts)
                        .sum();
                    self.values.push(sum);
                }
                sink(seconds, 0, &self.values);
                // Keep to the rate, but never queue up a backlog.
                self.due = (self.due + self.every).max(Instant::now());
                continue;
            }
            if now >= until {
                return Ok(());
            }
            std::thread::sleep((self.due.min(until) - now).min(Duration::from_millis(5)));
        }
    }

    fn close(&mut self) {
        if !self.closed {
            self.closed = true;
            let _ = self.stream.shutdown(std::net::Shutdown::Both);
        }
    }
}

impl Drop for TsLink {
    fn drop(&mut self) {
        self.close();
    }
}

/// A stand-in ECU on this computer, for trying the live screens with no
/// car. It answers the two messages a live connection uses.
pub mod pretend {
    use super::*;
    use std::net::TcpListener;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    /// The whole block of live values at a time in seconds.
    pub type Block = Box<dyn Fn(f64) -> Vec<u8> + Send>;

    pub struct PretendEcu {
        pub address: SocketAddr,
        stop: Arc<AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl PretendEcu {
        /// `layout` says what the ECU calls itself and how it is asked;
        /// its channels and fields are not used.
        pub fn start(layout: Layout, block: Block) -> std::io::Result<Self> {
            let listener = TcpListener::bind(("127.0.0.1", 0))?;
            listener.set_nonblocking(true)?;
            let address = listener.local_addr()?;
            let stop = Arc::new(AtomicBool::new(false));
            let flag = Arc::clone(&stop);
            let thread = std::thread::spawn(move || run(&listener, &layout, &block, &flag));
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

    fn answer(code: u8, body: &[u8]) -> Vec<u8> {
        let mut message = Vec::with_capacity(body.len() + 1);
        message.push(code);
        message.extend(body);
        wrap(&message)
    }

    fn run(listener: &TcpListener, layout: &Layout, block: &Block, stop: &AtomicBool) {
        let began = Instant::now();
        while !stop.load(Ordering::Relaxed) {
            let mut stream = match listener.accept() {
                Ok((stream, _)) => stream,
                Err(_) => {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                }
            };
            let _ = stream.set_nodelay(true);
            if stream.set_nonblocking(true).is_err() {
                continue;
            }
            let mut inbox = Vec::new();
            // One caller at a time, until it hangs up or goes quiet.
            while !stop.load(Ordering::Relaxed) {
                let until = Instant::now() + Duration::from_secs(5);
                let keep_going = || !stop.load(Ordering::Relaxed);
                let Ok(message) = unwrap(&mut stream, &mut inbox, until, &keep_going) else {
                    break;
                };
                let reply = if message == layout.hello {
                    answer(OK, layout.signature.as_bytes())
                } else if let Some((offset, count)) = layout.asked(&message) {
                    let all = block(began.elapsed().as_secs_f64());
                    match all.get(offset..offset + count) {
                        Some(part) => answer(OK, part),
                        None => answer(OUT_OF_RANGE, &[]),
                    }
                } else {
                    answer(UNRECOGNISED, &[])
                };
                if send(&mut stream, &reply, Instant::now() + ANSWER_WITHIN).is_err() {
                    break;
                }
            }
        }
    }
}

/// Fill in the parts of a layout a definition file may leave out.
pub fn chunk_or_usual(chunk: Option<usize>, block_size: usize) -> usize {
    chunk
        .filter(|chunk| *chunk > 0)
        .unwrap_or(USUAL_CHUNK)
        .min(block_size.max(1))
        .min(usize::from(u16::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout() -> Layout {
        let field = |offset, stored, scale| Field {
            offset,
            stored,
            bits: None,
            scale,
            translate: 0.0,
        };
        let channel = |name: &str, unit: &str| LiveChannel {
            name: name.to_owned(),
            unit: unit.to_owned(),
            rate_hz: 50.0,
            states: Vec::new(),
        };
        Layout {
            signature: "rusEFI master.2026.11.13.test.1".to_owned(),
            hello: b"S".to_vec(),
            get: pattern("O%2o%2c").unwrap(),
            block_size: 12,
            chunk: 5,
            big_endian: false,
            channels: vec![
                channel("Engine Speed", "RPM"),
                channel("Coolant Temperature", "deg C"),
                channel("Knock", "Volts"),
                channel("Warning", ""),
            ],
            added: Vec::new(),
            fields: vec![
                field(0, Stored::U16, 1.0),
                field(2, Stored::S16, 0.01),
                field(4, Stored::F32, 1.0),
                Field {
                    offset: 8,
                    stored: Stored::U32,
                    bits: Some((15, 15)),
                    scale: 1.0,
                    translate: 0.0,
                },
            ],
        }
    }

    fn block(seconds: f64) -> Vec<u8> {
        let layout = layout();
        let mut block = vec![0u8; layout.block_size];
        layout.fields[0].store(&mut block, false, 3000.0 + seconds);
        layout.fields[1].store(&mut block, false, -12.34);
        layout.fields[2].store(&mut block, false, 0.75);
        block[9] = 0x80;
        block
    }

    #[test]
    fn a_message_is_wrapped_with_its_length_and_a_crc() {
        // The CRC-32 of "S" is 0x2060EFC3.
        assert_eq!(wrap(b"S"), [0, 1, b'S', 0x20, 0x60, 0xEF, 0xC3]);
        assert_eq!(
            pattern("O%2o%2c"),
            Some(vec![Piece::Byte(b'O'), Piece::Offset, Piece::Count])
        );
        assert_eq!(
            pattern(r"r\x00\x07%2o%2c").map(|pieces| pieces.len()),
            Some(5)
        );
        assert_eq!(pattern(r"r\$tsCanId\x07%2o%2c"), None);
        assert_eq!(pattern("A"), Some(vec![Piece::Byte(b'A')]));
        let layout = layout();
        assert_eq!(layout.ask(0x0102, 5), [b'O', 0x02, 0x01, 5, 0]);
        assert_eq!(layout.asked(&[b'O', 0x02, 0x01, 5, 0]), Some((0x0102, 5)));
        assert_eq!(layout.asked(b"S"), None);
    }

    #[test]
    fn values_are_stored_and_shown_the_same_either_way_round() {
        for big_endian in [false, true] {
            let mut block = vec![0u8; 16];
            let field = |offset, stored, scale, translate| Field {
                offset,
                stored,
                bits: None,
                scale,
                translate,
            };
            let coolant = field(0, Stored::S16, 0.01, 0.0);
            coolant.store(&mut block, big_endian, -12.34);
            assert!((coolant.shown(&block, big_endian) + 12.34).abs() < 0.006);
            let pressure = field(2, Stored::U16, 1.0 / 30.0, 0.0);
            pressure.store(&mut block, big_endian, 101.3);
            assert!((pressure.shown(&block, big_endian) - 101.3).abs() < 0.02);
            let offsetted = field(4, Stored::U08, 1.0, -40.0);
            offsetted.store(&mut block, big_endian, 85.0);
            assert_eq!(offsetted.shown(&block, big_endian), 85.0);
            let level = field(8, Stored::F32, 1.0, 0.0);
            level.store(&mut block, big_endian, 0.75);
            assert_eq!(level.shown(&block, big_endian), 0.75);
            // Past the end of the block there is nothing to show.
            assert!(
                field(14, Stored::U32, 1.0, 0.0)
                    .shown(&block, big_endian)
                    .is_nan()
            );
        }
        let flag = Field {
            offset: 0,
            stored: Stored::U32,
            bits: Some((9, 10)),
            scale: 1.0,
            translate: 0.0,
        };
        assert_eq!(flag.shown(&[0x00, 0x06, 0, 0], false), 3.0);
        assert_eq!(flag.shown(&[0, 0, 0x04, 0x00], true), 2.0);
    }

    #[test]
    fn a_stand_in_ecu_is_asked_what_it_is_and_streams_its_values() {
        let ecu = pretend::PretendEcu::start(layout(), Box::new(block)).unwrap();
        let mut notes = Vec::new();
        let mut link = TsLink::connect(
            &ecu.address.to_string(),
            layout(),
            50.0,
            &|signature| signature == layout().signature,
            &mut notes,
        )
        .unwrap();
        assert!(notes.iter().any(|note| note.contains("rusEFI master")));
        assert_eq!(link.channels().len(), 4);
        let mut blocks = Vec::new();
        let began = Instant::now();
        while blocks.len() < 5 {
            assert!(began.elapsed() < Duration::from_secs(10));
            link.read(Duration::from_millis(25), &mut |seconds, first, values| {
                blocks.push((seconds, first, values.to_vec()));
            })
            .unwrap();
        }
        let (seconds, first, values) = &blocks[4];
        assert_eq!(*first, 0);
        assert!(*seconds > 0.05 && *seconds < 5.0);
        assert!((values[0] - 3000.0).abs() < 10.0);
        assert!((values[1] + 12.34).abs() < 0.006);
        assert_eq!(values[2], 0.75);
        assert_eq!(values[3], 1.0);
        link.close();
        link.close();
        assert!(link.read(Duration::ZERO, &mut |_, _, _| {}).is_err());
    }

    #[test]
    fn a_different_ecu_a_silent_address_and_a_lost_ecu_each_say_what_happened() {
        let ecu = pretend::PretendEcu::start(layout(), Box::new(block)).unwrap();
        let address = ecu.address.to_string();
        let mut notes = Vec::new();
        let other = TsLink::connect(&address, layout(), 50.0, &|_| false, &mut notes);
        let message = other.err().unwrap().message;
        assert!(message.contains("definition file is for"), "{message}");
        assert!(notes.iter().any(|note| note.contains("It answered")));

        // A block larger than the ECU has is refused in plain words.
        let mut too_big = layout();
        too_big.block_size = 40;
        let refused = TsLink::connect(&address, too_big, 50.0, &|_| true, &mut Vec::new());
        let message = refused.err().unwrap().message;
        assert!(message.contains("outside what it has"), "{message}");

        let mut link =
            TsLink::connect(&address, layout(), 50.0, &|_| true, &mut Vec::new()).unwrap();
        drop(ecu);
        let began = Instant::now();
        let lost = loop {
            assert!(began.elapsed() < Duration::from_secs(10));
            if let Err(error) = link.read(Duration::from_millis(25), &mut |_, _, _| {}) {
                break error.message;
            }
        };
        assert!(!lost.is_empty());

        let nobody = TsLink::connect(&address, layout(), 50.0, &|_| true, &mut Vec::new());
        assert!(nobody.err().unwrap().message.contains("Nothing answered"));
        assert!(
            TsLink::connect("not an address", layout(), 50.0, &|_| true, &mut Vec::new()).is_err()
        );
    }
}
