//! A recording of M1 Tune talking to an M1, read as a log.
//!
//! A network capture (`.pcapng`) of the cable between the PC and the ECU
//! holds everything M1 Tune asked for and everything the ECU sent back.
//! What M1 Tune asked for says where each value in a data packet lives in
//! the ECU; the package says which channel that is. The values then go
//! through the same sums as a live connection's, so a recording is also a
//! way to try the live decoding on a real ECU's data with no car.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
};

use super::live::{self, CHECKED, ENOUGH, Kind, MAY_MISS, NO_VALUE};
use crate::{
    ecu::{
        EcuError, EcuResult,
        live::{Capture, CaptureGroup, LiveChannel, MAX_CAPTURE_VALUES},
        xcp::{self, Arrived},
    },
    motec_capture::xcp::XcpCatalog,
};

/// Largest single block of a capture file that is believed.
const MAX_BLOCK: usize = 64 * 1024 * 1024;

type States = BTreeMap<(u8, u32), std::sync::Arc<BTreeSet<i64>>>;

fn not_one(what: &str) -> EcuError {
    EcuError::invalid(format!("This is not a recording unitune can read: {what}."))
}

/// One place in a data packet: where in the ECU it was read from.
#[derive(Clone, Copy)]
struct Entry {
    extension: u8,
    address: u32,
    words: u8,
}

#[derive(Default)]
struct Asked {
    event: Option<u16>,
    /// Each data packet of the list, as its entries.
    packets: Vec<Vec<Option<Entry>>>,
}

/// Where a data packet's known values go.
struct Block {
    group: usize,
    /// How many four-byte values the packet must hold.
    words: usize,
    /// Which of them are channels, and how each is shown.
    picks: Vec<(usize, Kind)>,
    /// Which of them the package says hold one of a few named states, and
    /// the values those states have.
    states: Vec<(usize, std::sync::Arc<BTreeSet<i64>>)>,
    /// How many samples have been checked against those states.
    checked: usize,
}

/// One stretch of streaming: from M1 Tune setting up what it wanted until
/// it set up afresh or the recording ended.
#[derive(Default)]
struct Sitting {
    asked: Vec<Asked>,
    pointer: Option<(usize, usize, usize)>,
    blocks: BTreeMap<(u16, u8), Option<Block>>,
    channels: Vec<LiveChannel>,
    seen: BTreeSet<(u8, u32)>,
    groups: Vec<CaptureGroup>,
    markers: Vec<(f64, String)>,
    began: Option<f64>,
    ended: f64,
    packets: usize,
    values: usize,
    /// Values M1 Tune asked for that the package does not describe.
    unknown: usize,
    /// Data packets that did not fit what was asked for.
    odd: usize,
    /// State readings checked, and how many held a value the package does
    /// not list for that channel.
    states: usize,
    strays: usize,
    /// A longer stretch has been read since, so this one's data was let
    /// go to make room. Only its counts are left.
    let_go: bool,
}

/// What reading a recording found, beyond the data itself.
pub(super) struct Found {
    pub capture: Capture,
    pub remark: String,
    /// Said when the numbers do not look like this package's.
    pub doubt: Option<String>,
}

/// What a package says about the ECU's memory, as far as a recording
/// needs it.
pub(super) struct Layout {
    /// The channel at each place, and how its four bytes are shown.
    known: BTreeMap<(u8, u32), (LiveChannel, Kind)>,
    /// Places the package says hold one of a few named states, with the
    /// values those states have. A recording made with a different package
    /// in the ECU puts other numbers there, which is how a mismatch is
    /// noticed.
    states: States,
    /// Samples a second of each of the ECU's clocks.
    rates: BTreeMap<u16, f64>,
}

impl Layout {
    pub(super) fn of(catalog: &XcpCatalog) -> Self {
        Self {
            known: live::wanted(catalog, f64::INFINITY)
                .into_iter()
                .map(|wanted| {
                    (
                        (wanted.extension, wanted.address),
                        (wanted.channel, wanted.kind),
                    )
                })
                .collect(),
            states: catalog
                .entries()
                .iter()
                .filter_map(|entry| {
                    let [candidate] = entry.candidates.as_slice() else {
                        return None;
                    };
                    let listed = catalog.enums().get(&candidate.enum_id?)?;
                    let allowed: BTreeSet<i64> =
                        listed.values.iter().map(|value| value.value).collect();
                    (!allowed.is_empty())
                        .then(|| ((entry.base, entry.offset), std::sync::Arc::new(allowed)))
                })
                .collect(),
            rates: catalog
                .events()
                .iter()
                .map(|event| (event.index, event.rate_hz))
                .collect(),
        }
    }
}

pub(super) fn read(layout: &Layout, mut input: impl Read, name: &str) -> EcuResult<Found> {
    let Layout {
        known,
        states,
        rates,
    } = layout;

    let mut head = [0u8; 8];
    let mut body = Vec::new();
    // Each interface's link kind and how many clock ticks make a second.
    let mut interfaces: Vec<(u16, f64)> = Vec::new();
    let mut sittings: BTreeMap<u16, Vec<Sitting>> = BTreeMap::new();
    let mut total = 0usize;
    let mut full = false;
    let mut first_block = true;
    loop {
        match input.read_exact(&mut head) {
            Ok(()) => {}
            Err(_) if !first_block => break,
            Err(_) => return Err(not_one("it is empty")),
        }
        let kind = u32::from_le_bytes(head[..4].try_into().expect("four bytes"));
        let length = u32::from_le_bytes(head[4..].try_into().expect("four bytes")) as usize;
        if first_block {
            match kind {
                0x0a0d_0d0a => {}
                0xa1b2_c3d4 | 0xd4c3_b2a1 | 0xa1b2_3c4d | 0x4d3c_b2a1 => {
                    return Err(not_one(
                        "it is the older .pcap kind; save it from Wireshark as .pcapng",
                    ));
                }
                _ => return Err(not_one("it does not start as a network capture does")),
            }
            first_block = false;
        }
        if !(12..=MAX_BLOCK).contains(&length) || !length.is_multiple_of(4) {
            // Written on a computer of the other byte order, or damaged.
            break;
        }
        body.resize(length - 8, 0);
        if input.read_exact(&mut body).is_err() {
            break;
        }
        let block = &body[..length - 12];
        match kind {
            0x0a0d_0d0a => {
                if block.get(..4) != Some(&0x1a2b_3c4du32.to_le_bytes()) {
                    return Err(not_one(
                        "it was written in a byte order unitune does not read",
                    ));
                }
                interfaces.clear();
            }
            1 if block.len() >= 8 => {
                let link = u16::from_le_bytes([block[0], block[1]]);
                interfaces.push((link, ticks_a_second(&block[8..])));
            }
            6 if block.len() >= 20 => {
                let word = |at: usize| {
                    u32::from_le_bytes(block[at..at + 4].try_into().expect("four bytes"))
                };
                let Some(&(link, ticks)) = interfaces.get(word(0) as usize) else {
                    continue;
                };
                let seconds = ((u64::from(word(4)) << 32) | u64::from(word(8))) as f64 / ticks;
                let captured = (word(12) as usize).min(block.len() - 20);
                let Some((from, to, payload)) = datagram(link, &block[20..20 + captured]) else {
                    continue;
                };
                let Some(packet) = xcp_body(payload) else {
                    continue;
                };
                if to == xcp::DEFAULT_PORT {
                    let stretches = sittings.entry(from).or_default();
                    let before = stretches.len();
                    command(stretches, packet);
                    // A new stretch has begun, so the ones before it are
                    // over: only the longest of those is worth its room.
                    if stretches.len() > before {
                        total = keep_the_longest(&mut sittings, from);
                    }
                } else if from == xcp::DEFAULT_PORT
                    && let Some(sitting) = sittings
                        .get_mut(&to)
                        .and_then(|all| all.last_mut())
                        .filter(|sitting| !sitting.let_go)
                {
                    let before = sitting.values;
                    answer(sitting, packet, seconds, known, states);
                    total += sitting.values - before;
                    if total > MAX_CAPTURE_VALUES {
                        full = true;
                        break;
                    }
                }
            }
            _ => {}
        }
    }

    let sat = sittings
        .values()
        .flatten()
        .filter(|s| s.packets > 0)
        .count();
    let Some(best) = sittings
        .into_values()
        .flatten()
        .filter(|sitting| !sitting.let_go)
        .max_by_key(|sitting| sitting.packets)
        .filter(|sitting| sitting.packets > 0 && !sitting.channels.is_empty())
    else {
        return Err(EcuError::unavailable(
            "No live data from an M1 was found in this recording. It has to be a recording of the network cable while M1 Tune was connected to the ECU, and the open tune's package has to be the one that was in the ECU.",
        ));
    };
    let mut channels = best.channels;
    // The rate each channel was sent at: its list's, as M1 Tune set it.
    for (list, asked) in best.asked.iter().enumerate() {
        let Some(rate) = asked.event.and_then(|event| rates.get(&event)) else {
            continue;
        };
        for packet in 0..asked.packets.len() {
            if let Some(Some(block)) = best.blocks.get(&(list as u16, packet as u8)) {
                let group = &best.groups[block.group];
                for channel in &mut channels[group.first..group.first + group.width] {
                    channel.rate_hz = *rate;
                }
            }
        }
    }
    let mut remark = format!(
        "A recording of M1 Tune and the ECU: {} channels, {} data packets.",
        channels.len(),
        best.packets
    );
    // Said first, where a long line on the screen cannot hide it.
    if full {
        remark
            .push_str(" It is too long to hold whole: what is shown stops where the room ran out.");
    }
    if sat > 1 {
        remark.push_str(&format!(
            " M1 Tune set up its data {sat} times in this recording; the longest stretch is shown."
        ));
    }
    if best.unknown > 0 {
        remark.push_str(&format!(
            " {} values M1 Tune asked for are not in this package's list and were left out.",
            best.unknown
        ));
    }
    if best.odd > 0 {
        remark.push_str(&format!(
            " {} data packets did not fit what M1 Tune asked for and were left out.",
            best.odd
        ));
    }
    // A package that fits puts a listed state in nearly every such place.
    let doubt = (best.states >= ENOUGH && best.strays as f64 > best.states as f64 * MAY_MISS)
        .then(|| {
            live::does_not_fit(
                best.strays,
                best.states,
                "The recording was most likely made with a different package or firmware in the ECU, so the channel names here cannot be trusted. Open the tune that was in the ECU when it was recorded.",
            )
        });
    Ok(Found {
        capture: Capture {
            source: format!("M1 Tune recording {name}"),
            channels,
            groups: best.groups,
            markers: best.markers,
            duration: best.ended,
            cut_short: false,
        },
        remark,
        doubt,
    })
}

/// Let go of the data of every finished stretch but the longest, and say
/// how many values are still held. The stretch that has just begun on
/// `current` is the only one not finished. A long recording in which M1
/// Tune set its data up many times would otherwise fill the room with
/// stretches that are never shown.
fn keep_the_longest(sittings: &mut BTreeMap<u16, Vec<Sitting>>, current: u16) -> usize {
    let finished = |port: u16, index: usize, count: usize| port != current || index + 1 < count;
    let longest = sittings
        .iter()
        .flat_map(|(port, all)| {
            all.iter()
                .enumerate()
                .filter(|(index, sitting)| finished(*port, *index, all.len()) && !sitting.let_go)
                .map(|(index, sitting)| (sitting.packets, *port, index))
        })
        .max();
    let mut held = 0;
    for (port, all) in sittings.iter_mut() {
        let count = all.len();
        for (index, sitting) in all.iter_mut().enumerate() {
            let keep = !finished(*port, index, count)
                || longest.is_some_and(|(_, best_port, best)| (best_port, best) == (*port, index));
            if keep {
                held += sitting.values;
            } else if !sitting.let_go {
                sitting.let_go = true;
                sitting.groups = Vec::new();
                sitting.channels = Vec::new();
                sitting.markers = Vec::new();
                sitting.blocks = BTreeMap::new();
                sitting.seen = BTreeSet::new();
            }
        }
    }
    held
}

/// How many of an interface's clock ticks make a second, from its options.
fn ticks_a_second(mut options: &[u8]) -> f64 {
    while options.len() >= 4 {
        let code = u16::from_le_bytes([options[0], options[1]]);
        let length = usize::from(u16::from_le_bytes([options[2], options[3]]));
        let padded = length.div_ceil(4) * 4;
        if code == 0 || options.len() < 4 + padded {
            break;
        }
        // Option 9 is the clock's resolution: a power of ten, or of two
        // when the top bit is set.
        if code == 9 && length == 1 {
            let value = options[4];
            return if value & 0x80 == 0 {
                10f64.powi(i32::from(value))
            } else {
                2f64.powi(i32::from(value & 0x7f))
            };
        }
        options = &options[4 + padded..];
    }
    1e6
}

/// The UDP datagram in a captured frame: the ports it went between and
/// what it carried.
fn datagram(link: u16, frame: &[u8]) -> Option<(u16, u16, &[u8])> {
    let packet = match link {
        // No link header beyond four bytes naming the protocol.
        0 => frame.get(4..)?,
        // Ethernet, with or without a VLAN tag.
        1 => match frame.get(12..14)? {
            [0x81, 0x00] => frame.get(18..)?,
            _ => frame.get(14..)?,
        },
        _ => return None,
    };
    let udp = match packet.first()? >> 4 {
        4 => {
            let header = usize::from(packet[0] & 0x0f) * 4;
            (*packet.get(9)? == 17).then(|| packet.get(header..))??
        }
        6 => (*packet.get(6)? == 17).then(|| packet.get(40..))??,
        _ => return None,
    };
    let port = |at: usize| Some(u16::from_be_bytes([*udp.get(at)?, *udp.get(at + 1)?]));
    Some((port(0)?, port(2)?, udp.get(8..)?))
}

/// The body of a packet between M1 Tune and the ECU: a length, a counter,
/// then that many bytes.
fn xcp_body(datagram: &[u8]) -> Option<&[u8]> {
    let length = usize::from(u16::from_le_bytes([*datagram.first()?, *datagram.get(1)?]));
    (length > 0).then(|| datagram.get(4..4 + length))?
}

/// Follow what M1 Tune asked the ECU to send.
fn command(sittings: &mut Vec<Sitting>, body: &[u8]) {
    let word = |at: usize| {
        Some(usize::from(u16::from_be_bytes([
            *body.get(at)?,
            *body.get(at + 1)?,
        ])))
    };
    // Clearing the old setup starts a new sitting.
    if body[0] == 0xd6 || sittings.is_empty() {
        sittings.push(Sitting::default());
    }
    let sitting = sittings.last_mut().expect("one was just made");
    let mut step = || -> Option<()> {
        match body[0] {
            // How many lists.
            0xd5 => sitting.asked.resize_with(word(2)?, Asked::default),
            // How many data packets a list has.
            0xd4 => sitting
                .asked
                .get_mut(word(2)?)?
                .packets
                .resize_with(usize::from(*body.get(4)?), Vec::new),
            // How many entries a data packet has.
            0xd3 => sitting
                .asked
                .get_mut(word(2)?)?
                .packets
                .get_mut(usize::from(*body.get(4)?))?
                .resize(usize::from(*body.get(5)?), None),
            // Which entry is written next.
            0xe2 => {
                sitting.pointer = Some((
                    word(2)?,
                    usize::from(*body.get(4)?),
                    usize::from(*body.get(5)?),
                ));
            }
            // What the entry reads, then on to the next.
            0xe1 => {
                let (list, packet, entry) = sitting.pointer?;
                let address = u32::from_be_bytes(body.get(4..8)?.try_into().ok()?);
                *sitting
                    .asked
                    .get_mut(list)?
                    .packets
                    .get_mut(packet)?
                    .get_mut(entry)? = Some(Entry {
                    extension: body[3],
                    address,
                    words: body[2],
                });
                sitting.pointer = Some((list, packet, entry + 1));
            }
            // Which of the ECU's clocks sends the list.
            0xe0 => sitting.asked.get_mut(word(2)?)?.event = Some(word(4)? as u16),
            _ => {}
        }
        Some(())
    };
    let _ = step();
}

/// Take in what the ECU sent back.
fn answer(
    sitting: &mut Sitting,
    body: &[u8],
    seconds: f64,
    known: &BTreeMap<(u8, u32), (LiveChannel, Kind)>,
    states: &States,
) {
    match xcp::sort(body, true) {
        Arrived::Said(lines) => {
            let at = sitting
                .began
                .map_or(0.0, |began| (seconds - began).max(0.0));
            for line in lines {
                if let Some(plain) = xcp::from_the_tune(&line) {
                    sitting.markers.push((at, format!("ECU: {plain}")));
                }
            }
        }
        Arrived::Data {
            packet,
            list,
            values,
            ..
        } => {
            if !sitting.blocks.contains_key(&(list, packet)) {
                let block = lay_out(sitting, list, packet, known, states);
                sitting.blocks.insert((list, packet), block);
            }
            let Some(Some(block)) = sitting.blocks.get_mut(&(list, packet)) else {
                sitting.odd += 1;
                return;
            };
            let (words, _) = values.as_chunks::<4>();
            if words.len() != block.words || values.len() != block.words * 4 {
                sitting.odd += 1;
                return;
            }
            if block.checked < CHECKED {
                block.checked += 1;
                for (word, allowed) in &block.states {
                    let raw = u32::from_be_bytes(words[*word]);
                    if raw == NO_VALUE {
                        continue;
                    }
                    sitting.states += 1;
                    if !allowed.contains(&i64::from(raw as i32)) {
                        sitting.strays += 1;
                    }
                }
            }
            let began = *sitting.began.get_or_insert(seconds);
            let at = (seconds - began).max(0.0);
            sitting.ended = sitting.ended.max(at);
            sitting.packets += 1;
            sitting.values += block.picks.len();
            let group = &mut sitting.groups[block.group];
            group.seconds.push(at);
            group.values.extend(
                block
                    .picks
                    .iter()
                    .map(|(word, kind)| kind.shown(words[*word])),
            );
        }
        _ => {}
    }
}

/// Work out, the first time a data packet of this kind arrives, which of
/// its values are channels the package knows. `None` when M1 Tune never
/// said what the packet holds, or none of it is known.
fn lay_out(
    sitting: &mut Sitting,
    list: u16,
    packet: u8,
    known: &BTreeMap<(u8, u32), (LiveChannel, Kind)>,
    states: &States,
) -> Option<Block> {
    let entries = sitting
        .asked
        .get(usize::from(list))?
        .packets
        .get(usize::from(packet))?
        .clone();
    let first = sitting.channels.len();
    let mut picks = Vec::new();
    let mut held = Vec::new();
    let mut words = 0usize;
    for entry in entries {
        let entry = entry?;
        for step in 0..u32::from(entry.words) {
            let place = (entry.extension, entry.address.wrapping_add(step * 4));
            if let Some(allowed) = states.get(&place) {
                held.push((words, std::sync::Arc::clone(allowed)));
            }
            match known.get(&place) {
                // A channel M1 Tune asked for twice is kept once.
                Some((channel, kind)) if sitting.seen.insert(place) => {
                    sitting.channels.push(channel.clone());
                    picks.push((words, *kind));
                }
                Some(_) => {}
                None => sitting.unknown += 1,
            }
            words += 1;
        }
    }
    if picks.is_empty() {
        return None;
    }
    sitting.groups.push(CaptureGroup {
        first,
        width: picks.len(),
        seconds: Vec::new(),
        values: Vec::new(),
    });
    Some(Block {
        group: sitting.groups.len() - 1,
        words,
        picks,
        states: held,
        checked: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A capture file with one network interface and these frames, each a
    /// tenth of a second after the last.
    fn capture(frames: &[Vec<u8>]) -> Vec<u8> {
        fn block(kind: u32, body: &[u8]) -> Vec<u8> {
            let padded = body.len().div_ceil(4) * 4;
            let length = (padded + 12) as u32;
            let mut out = Vec::new();
            out.extend(kind.to_le_bytes());
            out.extend(length.to_le_bytes());
            out.extend(body);
            out.resize(8 + padded, 0);
            out.extend(length.to_le_bytes());
            out
        }
        let mut file = block(
            0x0a0d_0d0a,
            &[
                0x4d, 0x3c, 0x2b, 0x1a, 1, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            ],
        );
        // Ethernet, the usual clock of a million ticks a second.
        file.extend(block(1, &[1, 0, 0, 0, 0, 0, 0, 0]));
        for (index, frame) in frames.iter().enumerate() {
            let ticks = (index as u64 + 1) * 100_000;
            let mut body = Vec::new();
            body.extend(0u32.to_le_bytes());
            body.extend(((ticks >> 32) as u32).to_le_bytes());
            body.extend((ticks as u32).to_le_bytes());
            body.extend((frame.len() as u32).to_le_bytes());
            body.extend((frame.len() as u32).to_le_bytes());
            body.extend(frame);
            file.extend(block(6, &body));
        }
        file
    }

    /// An Ethernet frame carrying one packet between M1 Tune and the ECU,
    /// over IPv6 as a real M130 speaks it.
    fn frame(from: u16, to: u16, counter: u16, body: &[u8]) -> Vec<u8> {
        let mut xcp = Vec::new();
        xcp.extend((body.len() as u16).to_le_bytes());
        xcp.extend(counter.to_le_bytes());
        xcp.extend(body);
        let mut out = vec![0u8; 12];
        out.extend([0x86, 0xdd]);
        let mut ip = vec![0x60, 0, 0, 0, 0, 0, 17, 64];
        ip.extend([0u8; 32]);
        out.extend(ip);
        out.extend(from.to_be_bytes());
        out.extend(to.to_be_bytes());
        out.extend(((xcp.len() + 8) as u16).to_be_bytes());
        out.extend([0, 0]);
        out.extend(xcp);
        out
    }

    fn layout() -> Layout {
        let channel = |name: &str, unit: &str| LiveChannel {
            name: name.to_owned(),
            unit: unit.to_owned(),
            rate_hz: 0.0,
            states: Vec::new(),
        };
        let state = std::sync::Arc::new(BTreeSet::from([0i64, 1, 2]));
        Layout {
            known: BTreeMap::from([
                ((1, 0x00), (channel("Engine State", ""), Kind::Signed)),
                ((1, 0x04), (channel("Fuel State", ""), Kind::Signed)),
                ((1, 0x08), (channel("Idle State", ""), Kind::Signed)),
                (
                    (1, 0x10),
                    (channel("Coolant Temperature", "C"), Kind::Number(1.0)),
                ),
                (
                    (1, 0x14),
                    (channel("Engine Speed", "rpm"), Kind::Number(1.0 / 6.0)),
                ),
            ]),
            states: BTreeMap::from([
                ((1, 0x00), std::sync::Arc::clone(&state)),
                ((1, 0x04), std::sync::Arc::clone(&state)),
                ((1, 0x08), state),
            ]),
            rates: BTreeMap::from([(3, 50.0)]),
        }
    }

    /// M1 Tune asking for one list of one data packet: three states in a
    /// row, a place the package does not know, then two numbers.
    fn setting_up() -> Vec<Vec<u8>> {
        let (pc, ecu) = (50_000, xcp::DEFAULT_PORT);
        let commands: [&[u8]; 9] = [
            &[0xd6],
            &[0xd5, 0, 0, 1],
            &[0xd4, 0, 0, 0, 1],
            &[0xd3, 0, 0, 0, 0, 3],
            &[0xe2, 0, 0, 0, 0, 0],
            &[0xe1, 0xff, 3, 1, 0, 0, 0, 0x00],
            &[0xe1, 0xff, 1, 1, 0, 0, 0, 0x0c],
            &[0xe1, 0xff, 2, 1, 0, 0, 0, 0x10],
            &[0xe0, 0x10, 0, 0, 0, 3, 1, 0],
        ];
        let mut frames = Vec::new();
        for (index, command) in commands.iter().enumerate() {
            frames.push(frame(pc, ecu, index as u16, command));
            frames.push(frame(ecu, pc, index as u16, &[0xff]));
        }
        frames
    }

    fn data(states: [u32; 3], coolant: f32, speed: f32) -> Vec<u8> {
        let mut body = vec![0, 7, 0, 0, 0, 0, 0, 9];
        for state in states {
            body.extend(state.to_be_bytes());
        }
        body.extend(0xdead_beefu32.to_be_bytes());
        body.extend(coolant.to_bits().to_be_bytes());
        body.extend(speed.to_bits().to_be_bytes());
        frame(xcp::DEFAULT_PORT, 50_000, 0, &body)
    }

    #[test]
    fn a_recording_of_m1_tune_reads_as_a_log() {
        let mut frames = setting_up();
        frames.push(data([2, 0, 1], 85.0, 6000.0));
        let mut text = vec![0xfc, 0x01];
        text.extend(b"12.5 10Hz:firmware: Low Oil Pressure: Low Oil Pressure\r\n");
        frames.push(frame(xcp::DEFAULT_PORT, 50_000, 0, &text));
        let mut text = vec![0xfc, 0x01];
        text.extend(b"12.6 sync_isr(4855): t 125\r\n");
        frames.push(frame(xcp::DEFAULT_PORT, 50_000, 0, &text));
        frames.push(data([2, 0, 1], 86.0, 7200.0));
        // A packet of the wrong length, and one for a list never set up.
        frames.push(frame(
            xcp::DEFAULT_PORT,
            50_000,
            0,
            &[0, 7, 0, 0, 0, 0, 0, 9, 1, 2, 3, 4],
        ));
        frames.push(frame(
            xcp::DEFAULT_PORT,
            50_000,
            0,
            &[0, 7, 0, 5, 0, 0, 0, 9, 1, 2, 3, 4],
        ));

        let found = read(&layout(), capture(&frames).as_slice(), "drive.pcapng").unwrap();
        let capture = &found.capture;
        let names: Vec<&str> = capture.channels.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Engine State",
                "Fuel State",
                "Idle State",
                "Coolant Temperature",
                "Engine Speed"
            ]
        );
        assert!(
            capture
                .channels
                .iter()
                .all(|channel| channel.rate_hz == 50.0)
        );
        let [group] = capture.groups.as_slice() else {
            panic!("one kind of data packet");
        };
        assert_eq!((group.first, group.width), (0, 5));
        assert_eq!(
            group.values,
            [2.0, 0.0, 1.0, 85.0, 1000.0, 2.0, 0.0, 1.0, 86.0, 1200.0]
        );
        // Time runs from the first data packet; the text came a tenth later.
        assert_eq!(group.seconds.len(), 2);
        assert!((group.seconds[1] - 0.3).abs() < 1e-6);
        assert_eq!(
            capture.markers.len(),
            1,
            "only what the tune said is marked"
        );
        assert_eq!(capture.markers[0].1, "ECU: Low Oil Pressure");
        assert!((capture.markers[0].0 - 0.1).abs() < 1e-6);
        assert!(found.remark.contains("5 channels, 2 data packets"));
        assert!(
            found
                .remark
                .contains("1 values M1 Tune asked for are not in this package")
        );
        assert!(found.remark.contains("2 data packets did not fit"));
        assert!(found.doubt.is_none());
    }

    #[test]
    fn a_recording_made_with_another_package_in_the_ecu_is_doubted() {
        // The right package: every state holds a listed value, or the
        // ECU's "no value".
        let mut frames = setting_up();
        for _ in 0..30 {
            frames.push(data([2, NO_VALUE, 1], 85.0, 6000.0));
        }
        let found = read(&layout(), capture(&frames).as_slice(), "x.pcapng").unwrap();
        assert!(found.doubt.is_none());

        // Another package: numbers sit where this one says states are.
        let mut frames = setting_up();
        for _ in 0..30 {
            frames.push(data(
                [1.0f32.to_bits(), 0, 101_325.0f32.to_bits()],
                85.0,
                6000.0,
            ));
        }
        let found = read(&layout(), capture(&frames).as_slice(), "x.pcapng").unwrap();
        let doubt = found.doubt.unwrap();
        assert!(doubt.contains("40 of 60"), "{doubt}");
        assert!(doubt.contains("cannot be trusted"));
    }

    #[test]
    fn only_the_longest_stretch_is_kept_and_shown() {
        // M1 Tune sets its data up three times: a short stretch, a long
        // one, then a short one from a new connection.
        let mut frames = setting_up();
        frames.push(data([2, 0, 1], 70.0, 6000.0));
        frames.extend(setting_up());
        for step in 0..5 {
            frames.push(data([2, 0, 1], 80.0 + step as f32, 6000.0));
        }
        // The same commands from another port of the PC.
        for frame in setting_up() {
            let mut frame = frame;
            // The PC's port is the UDP source of a command and the
            // destination of its answer: bytes 54..56 and 56..58.
            for at in [54, 56] {
                if frame[at..at + 2] == 50_000u16.to_be_bytes() {
                    frame[at..at + 2].copy_from_slice(&50_001u16.to_be_bytes());
                }
            }
            frames.push(frame);
        }
        let mut late = data([2, 0, 1], 99.0, 6000.0);
        late[56..58].copy_from_slice(&50_001u16.to_be_bytes());
        frames.push(late);
        // A straggler for the first connection's last stretch still counts.
        frames.push(data([2, 0, 1], 85.0, 6000.0));

        let found = read(&layout(), capture(&frames).as_slice(), "x.pcapng").unwrap();
        let [group] = found.capture.groups.as_slice() else {
            panic!("one kind of data packet");
        };
        let coolant: Vec<f32> = group.values.chunks(5).map(|sample| sample[3]).collect();
        assert_eq!(coolant, [80.0, 81.0, 82.0, 83.0, 84.0, 85.0]);
        assert!(
            found.remark.contains(
                "set up its data 3 times in this recording; the longest stretch is shown"
            ),
            "{}",
            found.remark
        );

        // The short stretches were let go as soon as a longer one ended.
        let mut sittings: BTreeMap<u16, Vec<Sitting>> = BTreeMap::new();
        let stretch = |packets: usize| Sitting {
            packets,
            values: packets * 5,
            ..Sitting::default()
        };
        sittings.insert(1, vec![stretch(3), stretch(9), stretch(4)]);
        sittings.insert(2, vec![stretch(7), stretch(0)]);
        // A stretch has just begun on port 2.
        let held = keep_the_longest(&mut sittings, 2);
        let gone = |port: u16, index: usize| sittings[&port][index].let_go;
        assert_eq!(
            [gone(1, 0), gone(1, 1), gone(1, 2), gone(2, 0), gone(2, 1)],
            [true, false, true, true, false]
        );
        assert_eq!(held, 45);
    }

    #[test]
    fn files_that_are_not_a_recording_say_so() {
        let said = |bytes: &[u8]| read(&layout(), bytes, "x").err().unwrap().message;
        assert!(said(&[]).contains("empty"));
        assert!(said(&[0xd4, 0xc3, 0xb2, 0xa1, 0, 0, 0, 0]).contains("save it from Wireshark"));
        assert!(said(b"hello there").contains("does not start"));
        // A capture with nothing from an ECU in it.
        assert!(said(&capture(&[])).contains("No live data from an M1"));
    }
}
