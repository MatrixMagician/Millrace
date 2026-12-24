//! `Utils::Misc::friendlyUnit` from upstream's `src/base/utils/misc.cpp`, for messages.

/// Units with the number of decimals upstream shows for each.
const UNITS: [(&str, usize); 7] = [("B", 0), ("KiB", 1), ("MiB", 1), ("GiB", 2), ("TiB", 3), ("PiB", 3), ("EiB", 3)];

/// `None` gives `Unknown`.
pub fn friendly_unit(bytes: Option<u64>) -> String {
    let Some(bytes) = bytes else {
        return "Unknown".to_owned();
    };
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    let (name, decimals) = UNITS[unit];
    // Upstream cuts the further decimals off.
    let scale = 10_f64.powi(i32::try_from(decimals).unwrap_or_default());
    format!("{:.decimals$}\u{a0}{name}", (value * scale).floor() / scale)
}
