//! Units for display only. Every channel is recorded in the unit its source
//! states (the DBC's), and shown in the unit picked for it in the settings.

/// A unit name reduced to compare: lower case, without degree signs.
fn plain(unit: &str) -> String {
    let unit = unit
        .trim()
        .to_lowercase()
        .replace(['°', 'º'], "")
        .replace("deg ", "")
        .replace("deg", "");
    match unit.as_str() {
        "celsius" | "degc" => "c".into(),
        "fahrenheit" => "f".into(),
        "kph" | "kmh" | "km/hr" => "km/h".into(),
        "lambda" | "la" => "la".into(),
        other => other.to_owned(),
    }
}

/// How a value in `base` is shown in `shown`, as a scale and an offset
/// (`shown = base * scale + offset`). `None` when the two are not the same
/// kind of thing.
pub fn conversion(base: &str, shown: &str) -> Option<(f64, f64)> {
    let (base, shown) = (plain(base), plain(shown));
    if base == shown {
        return Some((1.0, 0.0));
    }
    const KPA_PSI: f64 = 0.145_037_738;
    const KMH_MPH: f64 = 0.621_371_192;
    Some(match (base.as_str(), shown.as_str()) {
        ("c", "f") => (1.8, 32.0),
        ("f", "c") => (1.0 / 1.8, -32.0 / 1.8),
        ("kpa", "psi") => (KPA_PSI, 0.0),
        ("psi", "kpa") => (1.0 / KPA_PSI, 0.0),
        ("kpa", "bar") => (0.01, 0.0),
        ("bar", "kpa") => (100.0, 0.0),
        ("bar", "psi") => (100.0 * KPA_PSI, 0.0),
        ("psi", "bar") => (0.01 / KPA_PSI, 0.0),
        ("km/h", "mph") => (KMH_MPH, 0.0),
        ("mph", "km/h") => (1.0 / KMH_MPH, 0.0),
        _ => return None,
    })
}

/// The unit shown for a channel when the settings pick none. The stock
/// dash was set to metric speed, °C and PSI, so oil and fuel pressures
/// default to psi; manifold pressure stays in kPa, as on the mockups.
pub fn default_shown(name: &str, base: &str) -> String {
    let lower = name.to_lowercase();
    if plain(base) == "kpa" && (lower.contains("oil") || lower.contains("fuel")) {
        return "psi".into();
    }
    if matches!(plain(base).as_str(), "c") {
        return "°C".into();
    }
    base.to_owned()
}

/// How many decimals a reading in this unit is worth showing.
pub fn decimals(shown: &str, value: f64) -> usize {
    match plain(shown).as_str() {
        "la" | "lambda" | "afr" => 2,
        "v" | "bar" => 1,
        "psi" if value.abs() < 100.0 => 1,
        _ if value.abs() < 10.0 && value.fract() != 0.0 => 1,
        _ => 0,
    }
}

/// The units a channel recorded in `base` can be shown in, `base`'s own
/// kind first; empty when there is no other choice.
pub fn choices(base: &str) -> &'static [&'static str] {
    match plain(base).as_str() {
        "c" | "f" => &["°C", "F"],
        "kpa" | "psi" | "bar" => &["kPa", "psi", "bar"],
        "km/h" | "mph" => &["km/h", "mph"],
        _ => &[],
    }
}

/// Whether two unit names are the same unit.
pub fn same(a: &str, b: &str) -> bool {
    plain(a) == plain(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversions_round_trip() {
        let (scale, offset) = conversion("°C", "F").unwrap();
        assert!((100.0 * scale + offset - 212.0).abs() < 1e-9);
        let (scale, _) = conversion("kPa", "psi").unwrap();
        assert!((400.0 * scale - 58.0151).abs() < 1e-3);
        assert_eq!(conversion("C", "degC"), Some((1.0, 0.0)));
        assert_eq!(conversion("kPa", "C"), None);
        assert_eq!(default_shown("Engine Oil Pressure", "kPa"), "psi");
        assert_eq!(default_shown("Inlet Manifold Pressure", "kPa"), "kPa");
    }
}
