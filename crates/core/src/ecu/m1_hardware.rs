//! Fixed hardware of each MoTeC M1 ECU model: its connectors, what every
//! pin is, and the numbers a tune stores for each input and output.
//!
//! The table of models is generated from the `hardware.xml` in MoTeC's own
//! M1 system file, which is MoTeC's and is not part of this repository. To
//! build with it, generate `m1_hardware_models.rs` beside this file from
//! your own MoTeC install (it holds `pub(crate) const MODELS: &[Model]`)
//! and build with `--features motec-hardware`. Without it the I/O page
//! cannot name the pins of an M1 tune; everything else works.

#[cfg_attr(not(feature = "motec-hardware"), allow(unused_imports))]
use super::PinKind::{self, Fixed, Input, Output};

/// `(connector, position, short code, name as tunes store it, kind)`
pub(crate) type Pin = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    PinKind,
);

pub(crate) struct Model {
    /// Target identity in a package, such as `ecu60`.
    pub id: &'static str,
    pub display: &'static str,
    /// `(connector, description, pins per drawn row)`
    pub connectors: &'static [(&'static str, &'static str, &'static [u16])],
    pub pins: &'static [Pin],
    /// `(short code, name as tunes store it)` for every input and output,
    /// including those inside the ECU that have no pin.
    pub names: &'static [(&'static str, &'static str)],
    /// `(slot in a stored assignment, device letter, index, short code)`
    pub channels: &'static [(u8, u8, u8, &'static str)],
    /// `(short code, kind of input or output, what it can be used for)`
    pub uses: &'static [(&'static str, &'static str, &'static [&'static str])],
}

/// Uses that set an input or output up rather than read or drive it. A
/// function may leave these out, but an input or output that needs one can
/// only serve a function that asks for it.
pub(crate) const SETUP_USES: &[&str] = &[
    "IGN_LS_IOGROUP",
    "INJ_D_IO",
    "INJ_D_IOGROUP",
    "INJ_PH_IO",
    "INJ_PH_IOGROUP",
    "SERIAL_IO",
    "UDIG_IO",
];

/// Words in one stored assignment.
pub(crate) const ASSIGNMENT_WORDS: usize = 5;
pub(crate) const NOT_IN_USE: &str = "Not in Use";

impl Model {
    pub(crate) fn find(id: &str) -> Option<&'static Model> {
        MODELS.iter().find(|model| model.id == id)
    }

    /// Every input and output that can serve a function needing `wanted`,
    /// as `(name as tunes store it, kind)`, in hardware order.
    pub(crate) fn choices(&self, wanted: &[String]) -> Vec<(&'static str, &'static str)> {
        let asks = |method: &str| wanted.iter().any(|want| want == method);
        self.uses
            .iter()
            .filter(|(_, _, can)| {
                wanted
                    .iter()
                    .filter(|want| !SETUP_USES.contains(&want.as_str()))
                    .all(|want| can.contains(&want.as_str()))
                    && can
                        .iter()
                        .filter(|method| SETUP_USES.contains(method))
                        .all(|method| asks(method))
            })
            .filter_map(|(code, kind, _)| Some((self.name_of(code)?, *kind)))
            .collect()
    }

    pub(crate) fn name_of(&self, code: &str) -> Option<&'static str> {
        self.names
            .iter()
            .find(|(known, _)| *known == code)
            .map(|(_, name)| *name)
    }

    /// The input or output a stored assignment names. Each word holds a
    /// device letter and an index; an assignment of all zeros is unused.
    /// `None` when a word is set but names nothing this model has.
    pub(crate) fn decode(&self, words: [u32; ASSIGNMENT_WORDS]) -> Option<&'static str> {
        if words.iter().all(|word| *word == 0) {
            return Some(NOT_IN_USE);
        }
        // Outputs first, then analogue inputs, digital inputs, configuration.
        [1usize, 2, 0, 4].into_iter().find_map(|slot| {
            let word = words[slot];
            let (letter, index) = ((word >> 8) as u8, word as u8);
            (word != 0 && word >> 16 == 0)
                .then(|| {
                    self.channels.iter().find(|channel| {
                        (channel.0, channel.1, channel.2) == (slot as u8, letter, index)
                    })
                })
                .flatten()
                .and_then(|channel| self.name_of(channel.3))
        })
    }
}

#[cfg(feature = "motec-hardware")]
include!("m1_hardware_models.rs");

/// Without MoTeC's hardware file no model is known.
#[cfg(not(feature = "motec-hardware"))]
pub(crate) const MODELS: &[Model] = &[];

#[cfg(all(test, feature = "motec-hardware"))]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn every_model_has_each_pin_once_and_a_row_for_every_pin() {
        assert_eq!(MODELS.len(), 11);
        for model in MODELS {
            let places: BTreeSet<(&str, &str)> = model
                .pins
                .iter()
                .map(|(connector, position, ..)| (*connector, *position))
                .collect();
            assert_eq!(places.len(), model.pins.len(), "{}", model.display);
            for (connector, _, rows) in model.connectors {
                let drawn: u16 = rows.iter().sum();
                let pins = model.pins.iter().filter(|pin| pin.0 == *connector).count();
                assert_eq!(usize::from(drawn), pins, "{} {connector}", model.display);
            }
        }
        let m130 = Model::find("ecu60").unwrap();
        assert_eq!(m130.display, "M130");
        assert!(
            m130.pins
                .contains(&("A", "31", "OUT_HB3", "Half Bridge Output 3", Output))
        );
        assert!(
            m130.pins
                .contains(&("B", "4", "AT2", "Analogue Temperature Input 2", Input))
        );
        assert!(
            m130.pins
                .contains(&("A", "26", "BAT_POS", "Battery Positive", Fixed))
        );
    }

    #[test]
    fn stored_assignments_decode_to_the_names_a_tune_file_uses() {
        let m130 = Model::find("ecu60").unwrap();
        // Boost Normal Output on Half Bridge Output 3, as stored in a real
        // M130 archive: a drive word and the matching feedback input.
        assert_eq!(
            m130.decode([0, 0x643C, 0x611A, 0, 0]),
            Some("Half Bridge Output 3")
        );
        // Coolant temperature on Analogue Temperature Input 2.
        assert_eq!(
            m130.decode([0, 0, 0x6202, 0, 0]),
            Some("Analogue Temperature Input 2")
        );
        assert_eq!(m130.decode([0; 5]), Some(NOT_IN_USE));
        assert_eq!(
            m130.decode([0, 0x64FF, 0, 0, 0]),
            None,
            "nothing has that number"
        );
        assert_eq!(m130.name_of("INJ_PH_GLOBAL"), Some("Peak Hold Injector"));
        assert_eq!(m130.name_of("UDIG3A"), Some("UDIG 3 Hybrid A"));
    }
}
