//! A MoTeC M1 `.ld` log, as the ECU keeps it, written as a unitune capture
//! (`.unilog`): the file a recording on the Live screen makes, with every
//! channel named as that recording names it, so alarms, calculated
//! channels and layouts set up on live data find the same channels.
//!
//! The values are what the log holds, which is what M1 Tune shows: an
//! angle in `dBTDC` already reads before top dead centre, so only its unit
//! takes the live connection's name (`°BTDC`). Units the live connection
//! shows differently because it reads the stored number (Engine Load in
//! kilograms where the log has milligrams, a `%Trim` as a ratio) keep the
//! log's. A state channel carries the names the log's own table gives its
//! states. A sample the log marks invalid is no reading (NaN).

use std::io::Write;

use super::{angle_shown, live::channel_name};
use crate::{
    ecu::{
        EcuError, EcuResult,
        live::{LiveChannel, Recorder},
    },
    log::{LogChannel, LogDocument, LogFormat, NumericValue, SourceValidity},
};

/// What a `.ld` log became.
#[derive(Debug, Clone, PartialEq)]
pub struct FromLd {
    /// Channels written.
    pub channels: usize,
    /// Of those, how many hold states the log names.
    pub named: usize,
    /// Seconds from the first reading to the last.
    pub seconds: f64,
}

/// Channels sampled at one rate, consecutive in the capture's list.
struct Group {
    /// The first of them in the capture's list.
    first: usize,
    rate: u16,
    /// Where each is in the log.
    members: Vec<usize>,
    /// The most samples any of them holds.
    count: usize,
}

/// Write `log` to `out` as a capture. The channels are listed fastest rate
/// first, as the live connection lists them, and each moment of each rate
/// is one block, in time order.
pub fn ld_as_capture(log: &LogDocument, out: Box<dyn Write + Send>) -> EcuResult<FromLd> {
    if log.format() != LogFormat::NativeM1Ld {
        return Err(EcuError::invalid(
            "Only a MoTeC M1 .ld log can be turned into a .unilog this way.",
        ));
    }
    let all = log.channels();
    let mut order: Vec<usize> = (0..all.len()).collect();
    // Stable, so channels of one rate keep the log's order.
    order.sort_by_key(|&index| std::cmp::Reverse(rate_of(&all[index])));
    let mut taken = std::collections::BTreeSet::new();
    let mut channels = Vec::with_capacity(order.len());
    let mut groups: Vec<Group> = Vec::new();
    for &index in &order {
        let channel = &all[index];
        let rate = rate_of(channel);
        if rate == 0 {
            return Err(EcuError::invalid(format!(
                "The log's channel {} has no sample rate.",
                channel.name()
            )));
        }
        match groups.last_mut() {
            Some(group) if group.rate == rate => {
                group.members.push(index);
                group.count = group.count.max(channel.sample_count());
            }
            _ => groups.push(Group {
                first: channels.len(),
                rate,
                members: vec![index],
                count: channel.sample_count(),
            }),
        }
        channels.push(LiveChannel {
            name: unique(&mut taken, channel_name(channel.name()), channel.name()),
            unit: angle_shown(channel.unit())
                .map_or_else(|| channel.unit().to_owned(), |(_, unit)| unit),
            rate_hz: f64::from(rate),
            states: channel.states().to_vec(),
        });
    }
    if groups.iter().all(|group| group.count == 0) {
        return Err(EcuError::invalid("This log holds no readings."));
    }
    let mut recorder = Recorder::new(out, &source(log), &channels)?;
    let mut next = vec![0usize; groups.len()];
    let mut values = Vec::new();
    while let Some(at) = soonest(&groups, &next) {
        let group = &groups[at];
        let sample = next[at];
        values.clear();
        values.extend(
            group
                .members
                .iter()
                .map(|&member| reading(&all[member], sample)),
        );
        recorder.block(sample as f64 / f64::from(group.rate), group.first, &values)?;
        next[at] += 1;
    }
    recorder.finish()?;
    Ok(FromLd {
        channels: channels.len(),
        named: channels
            .iter()
            .filter(|channel| !channel.states.is_empty())
            .count(),
        seconds: groups
            .iter()
            .filter(|group| group.count > 0)
            .map(|group| (group.count - 1) as f64 / f64::from(group.rate))
            .fold(0.0, f64::max),
    })
}

/// The rate whose next sample comes soonest; at the same moment the
/// faster, which is listed first. Times are compared as whole numbers,
/// index over rate, so none is out of order by rounding.
fn soonest(groups: &[Group], next: &[usize]) -> Option<usize> {
    (0..groups.len())
        .filter(|&at| next[at] < groups[at].count)
        .min_by(|&a, &b| {
            let soon_a = next[a] as u64 * u64::from(groups[b].rate);
            let soon_b = next[b] as u64 * u64::from(groups[a].rate);
            soon_a.cmp(&soon_b).then(a.cmp(&b))
        })
}

fn rate_of(channel: &LogChannel) -> u16 {
    channel.sample_rate_hz().unwrap_or(0)
}

/// A sample as a capture holds it: no reading where the log marks it
/// invalid or holds no number.
fn reading(channel: &LogChannel, sample: usize) -> f32 {
    match (channel.validity_at(sample), channel.numeric_at(sample)) {
        (Some(SourceValidity::NativeValid), Some(NumericValue::Finite(value))) => value as f32,
        _ => f32::NAN,
    }
}

/// The live connection's name for a channel, unless another channel has
/// it already: then the log's own name, and failing that a number after it.
fn unique(taken: &mut std::collections::BTreeSet<String>, live: String, own: &str) -> String {
    let free = |name: &str, taken: &std::collections::BTreeSet<String>| {
        !taken.contains(&name.to_lowercase())
    };
    let name = if free(&live, taken) {
        live
    } else if free(own, taken) {
        own.to_owned()
    } else {
        (2..)
            .map(|number| format!("{own} {number}"))
            .find(|name| free(name, taken))
            .expect("a free name")
    };
    taken.insert(name.to_lowercase());
    name
}

/// What the capture says it came from: the ECU, when the log began, its
/// comment, and the file.
fn source(log: &LogDocument) -> String {
    let file = log.source_name();
    let Some(details) = log.native_details() else {
        return format!("MoTeC log {file}");
    };
    let mut said = format!("MoTeC {} {}", details.device, details.serial);
    let when = format!("{} {}", details.date, details.time);
    if !when.trim().is_empty() {
        said.push_str(&format!(", logged {}", when.trim()));
    }
    if !details.comment.trim().is_empty() {
        said.push_str(&format!(" ({})", details.comment.trim()));
    }
    said.push_str(&format!(", from {file}"));
    said
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_taken_name_falls_back_to_the_logs_own_and_then_a_number() {
        let mut taken = std::collections::BTreeSet::new();
        assert_eq!(
            unique(&mut taken, "Engine Speed".into(), "Engine.Speed"),
            "Engine Speed"
        );
        assert_eq!(
            unique(&mut taken, "Engine Speed".into(), "Engine Speed"),
            "Engine Speed 2"
        );
        assert_eq!(
            unique(&mut taken, "ENGINE SPEED".into(), "Engine.Speed"),
            "Engine.Speed"
        );
        assert_eq!(
            unique(&mut taken, "Engine Speed".into(), "Engine.Speed"),
            "Engine.Speed 2"
        );
    }
}
