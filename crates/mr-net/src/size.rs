//! `friendlyUnit` and `userFriendlyDuration` from upstream's `src/base/utils/misc.cpp`, in English.

/// Units with the number of decimals upstream shows for each.
const UNITS: [(&str, usize); 7] = [("B", 0), ("KiB", 1), ("MiB", 1), ("GiB", 2), ("TiB", 3), ("PiB", 3), ("EiB", 3)];

/// `None` gives `Unknown`.
pub fn friendly_unit(bytes: Option<u64>) -> String {
    friendly_unit_with(bytes, None)
}

/// `None` as `decimals` picks what suits the unit.
pub fn friendly_unit_with(bytes: Option<u64>, decimals: Option<u8>) -> String {
    let Some(bytes) = bytes else {
        return "Unknown".to_owned();
    };
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    let (name, usual) = UNITS[unit];
    let decimals = decimals.map_or(usual, usize::from);
    // Upstream cuts the further decimals off.
    let scale = 10_f64.powi(i32::try_from(decimals).unwrap_or_default());
    let value = (value * scale).floor() / scale;
    // Only 1000 to 1023 need a separator.
    let thousands = if value >= 1000.0 { "1," } else { "" };
    let rest = if value >= 1000.0 { value - 1000.0 } else { value };
    let width = if value >= 1000.0 { 3 + usize::from(decimals > 0) + decimals } else { 0 };
    format!("{thousands}{rest:0width$.decimals$}\u{a0}{name}")
}

/// Less than 0 gives the sign for infinity.
pub fn friendly_duration(seconds: i64) -> String {
    let (minutes, hours, days) = (seconds / 60, seconds / 3600, seconds / 86400);
    match seconds {
        ..0 => "∞".to_owned(),
        0 => "0".to_owned(),
        1..60 => "< 1m".to_owned(),
        _ if minutes < 60 => format!("{minutes}m"),
        _ if hours < 24 => format!("{hours}h {}m", minutes % 60),
        _ if days < 365 => format!("{days}d {}h", hours % 24),
        _ => format!("{}y {}d", days / 365, days % 365),
    }
}

#[cfg(test)]
mod tests {
    use super::{friendly_duration, friendly_unit, friendly_unit_with};

    #[test]
    fn sizes_are_cut_and_not_rounded() {
        let cases = [(0, "0 B"), (999, "999 B"), (1023, "1,023 B"), (1024, "1.0 KiB"), (1536, "1.5 KiB")];
        for (bytes, text) in cases.into_iter().chain([(1 << 40, "1.000 TiB"), ((1 << 20) - 1, "1,023.9 KiB")]) {
            assert_eq!(friendly_unit(Some(bytes)).replace('\u{a0}', " "), text);
        }
        assert_eq!(friendly_unit(None), "Unknown");
        assert_eq!(friendly_unit_with(Some(1536), Some(0)), "1\u{a0}KiB");
        assert_eq!(friendly_unit_with(Some(1536), Some(3)), "1.500\u{a0}KiB");
    }

    #[test]
    fn durations_have_two_units_at_most() {
        let cases = [
            (-1, "∞"),
            (0, "0"),
            (59, "< 1m"),
            (60, "1m"),
            (3599, "59m"),
            (3600, "1h 0m"),
            (86_399, "23h 59m"),
            (93_600, "1d 2h"),
            (31_536_000, "1y 0d"),
        ];
        for (seconds, text) in cases {
            assert_eq!(friendly_duration(seconds), text, "{seconds}");
        }
    }
}
