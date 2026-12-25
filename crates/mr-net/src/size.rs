//! `friendlyUnit` and `userFriendlyDuration` from upstream's `src/base/utils/misc.cpp`.

use mr_i18n::{fill, tr_as};

/// The number of decimals that upstream shows for each unit.
const DECIMALS: [usize; 7] = [0, 1, 1, 2, 3, 3, 3];

/// The name of the unit for 1024 to the power of `power`.
pub fn unit_name(power: usize) -> String {
    let name = match power {
        0 => tr_as("misc", "B", "bytes"),
        1 => tr_as("misc", "KiB", "kibibytes (1024 bytes)"),
        2 => tr_as("misc", "MiB", "mebibytes (1024 kibibytes)"),
        3 => tr_as("misc", "GiB", "gibibytes (1024 mibibytes)"),
        4 => tr_as("misc", "TiB", "tebibytes (1024 gibibytes)"),
        5 => tr_as("misc", "PiB", "pebibytes (1024 tebibytes)"),
        _ => tr_as("misc", "EiB", "exbibytes (1024 pebibytes)"),
    };
    name.into_owned()
}

/// `None` gives `Unknown`.
pub fn friendly_speed(bytes_per_second: Option<u64>) -> String {
    friendly_unit(bytes_per_second) + &per_second()
}

/// What follows a unit to make it a speed.
pub fn per_second() -> String {
    tr_as("misc", "/s", "per second").into_owned()
}

/// `None` gives `Unknown`.
pub fn friendly_unit(bytes: Option<u64>) -> String {
    friendly_unit_with(bytes, None)
}

/// `None` as `decimals` picks what suits the unit.
pub fn friendly_unit_with(bytes: Option<u64>, decimals: Option<u8>) -> String {
    let Some(bytes) = bytes else {
        return tr_as("misc", "Unknown", "Unknown (size)").into_owned();
    };
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < DECIMALS.len() {
        value /= 1024.0;
        unit += 1;
    }
    let (name, usual) = (unit_name(unit), DECIMALS[unit]);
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
        1..60 => tr_as("misc", "< 1m", "< 1 minute").into_owned(),
        _ if minutes < 60 => fill(&tr_as("misc", "%1m", "e.g: 10 minutes"), &[&minutes.to_string()]),
        _ if hours < 24 => two(&tr_as("misc", "%1h %2m", "e.g: 3 hours 5 minutes"), hours, minutes % 60),
        _ if days < 365 => two(&tr_as("misc", "%1d %2h", "e.g: 2 days 10 hours"), days, hours % 24),
        _ => two(&tr_as("misc", "%1y %2d", "e.g: 2 years 10 days"), days / 365, days % 365),
    }
}

fn two(text: &str, first: i64, second: i64) -> String {
    fill(text, &[&first.to_string(), &second.to_string()])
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
