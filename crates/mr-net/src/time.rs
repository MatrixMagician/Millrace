//! `QLocale::toString` for a date and time. Names of days and months are always English.

use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};

/// The short format of Qt's C locale.
pub const SHORT: &str = "d MMM yyyy HH:mm:ss";
/// For each locale its short format, its texts for the halves of the day and its digit zero.
/// Recorded from Qt by `tests/oracles/qsettings/date-formats.cpp`.
const FORMATS: &str = include_str!("date-formats.tsv");

/// Empty for a time out of range, as in upstream.
pub fn format(pattern: &str, seconds: i64) -> String {
    Timestamp::from_second(seconds)
        .map(|time| format_in(pattern, &time.to_zoned_datetime(TimeZone::system())))
        .unwrap_or_default()
}

/// In the short format of the system's locale. Empty for a time out of range.
pub fn short_date(seconds: i64) -> String {
    let variables = ["LC_ALL", "LC_TIME", "LANG"].iter().filter_map(|name| std::env::var(name).ok());
    let locale = variables.into_iter().find(|value| !value.is_empty()).unwrap_or_default();
    let time = Timestamp::from_second(seconds).map(|time| time.to_zoned_datetime(TimeZone::system()));
    time.map(|time| short_in(&locale, &time)).unwrap_or_default()
}

fn short_in(locale: &str, time: &ZonedDateTime) -> String {
    let name = locale.split(['.', '@']).next().unwrap_or_default();
    let language = name.split('_').next().unwrap_or_default();
    let find = |name: &str| FORMATS.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix('\t'));
    let fields = find(name).or_else(|| find(language)).unwrap_or_default();
    let mut fields = fields.split('\t');
    let (Some(pattern), Some(am), Some(pm), Some(zero)) = (fields.next(), fields.next(), fields.next(), fields.next())
    else {
        return format_in(SHORT, time);
    };
    let half = if time.hour() < 12 { am } else { pm };
    let text = format_with(pattern, half, time);
    let zero = zero.chars().next().map_or(0, u32::from);
    let digit = |letter: char| letter.to_digit(10).and_then(|digit| char::from_u32(zero + digit)).unwrap_or(letter);
    text.chars().map(digit).collect()
}

fn format_in(pattern: &str, time: &ZonedDateTime) -> String {
    format_with(pattern, if time.hour() < 12 { "AM" } else { "PM" }, time)
}

/// `half` is the locale's own text for this half of the day.
fn format_with(pattern: &str, half: &str, time: &ZonedDateTime) -> String {
    let letters: Vec<char> = pattern.chars().collect();
    let half_days = has_am_pm(&letters);
    let mut text = String::new();
    let mut index = 0;
    while let Some(&letter) = letters.get(index) {
        if letter == '\'' {
            index = read_quoted(&letters, index, &mut text);
            continue;
        }
        if letters[index..].starts_with(&['A', 'p']) {
            text += half;
            index += 2;
            continue;
        }
        let run = letters[index..].iter().take_while(|next| **next == letter).count();
        let (part, used) = field(letter, run, half_days, time);
        text += &part;
        index += used;
        // `AP` is one field.
        if matches!(letter, 'a' | 'A') && letters.get(index).is_some_and(|next| matches!(next, 'p' | 'P')) {
            index += 1;
        }
    }
    text
}

/// Writes one field and returns how many letters it took.
fn field(letter: char, run: usize, half_days: bool, time: &ZonedDateTime) -> (String, usize) {
    let number = |value: i8| match run {
        1 => (value.to_string(), 1),
        _ => (format!("{value:02}"), 2),
    };
    let name = |short: &str, long: &str| match run {
        3 => (time.strftime(short).to_string(), 3),
        _ => (time.strftime(long).to_string(), 4),
    };
    match letter {
        'd' if run > 2 => name("%a", "%A"),
        'd' => number(time.day()),
        'M' if run > 2 => name("%b", "%B"),
        'M' => number(time.month()),
        'y' if run >= 4 => (format!("{:04}", time.year()), 4),
        'y' if run >= 2 => (format!("{:02}", time.year() % 100), 2),
        'h' if half_days => number((time.hour() + 11) % 12 + 1),
        'h' | 'H' => number(time.hour()),
        'm' => number(time.minute()),
        's' => number(time.second()),
        // Plugins give whole seconds.
        'z' if run >= 3 => ("000".to_owned(), 3),
        'z' => ("0".to_owned(), 1),
        'a' => (time.strftime("%P").to_string(), 1),
        'A' => (time.strftime("%p").to_string(), 1),
        't' if run == 1 => (time.strftime("%Z").to_string(), 1),
        't' if run == 2 => (time.strftime("%z").to_string(), 2),
        't' if run == 3 => (time.strftime("%:z").to_string(), 3),
        // Qt writes a long name such as `Central European Standard Time`.
        't' => (time.time_zone().iana_name().map_or_else(|| time.strftime("%Z").to_string(), str::to_owned), 4),
        _ => (letter.to_string(), 1),
    }
}

/// Appends the text in quotes at `start` and returns the index after it. Two quotes stand for one.
fn read_quoted(letters: &[char], start: usize, text: &mut String) -> usize {
    let mut index = start + 1;
    if letters.get(index) == Some(&'\'') {
        text.push('\'');
        return index + 1;
    }
    while let Some(&letter) = letters.get(index) {
        index += 1;
        if letter == '\'' {
            if letters.get(index) != Some(&'\'') {
                break;
            }
            index += 1;
        }
        text.push(letter);
    }
    index
}

fn has_am_pm(letters: &[char]) -> bool {
    let mut in_quotes = false;
    letters.iter().any(|letter| {
        in_quotes ^= *letter == '\'';
        !in_quotes && matches!(letter, 'a' | 'A')
    })
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use jiff::tz::TimeZone;

    use super::{SHORT, format, format_in, short_in};

    /// The texts come from a plugin in qBittorrent 5.3.1.
    #[test]
    fn formats_as_qt() {
        let time = Timestamp::from_second(1_700_000_000).unwrap().to_zoned_datetime(TimeZone::UTC);
        for (pattern, text) in [
            ("yyyy-MM-dd hh:mm:ss", "2023-11-14 22:13:20"),
            ("d/M/yy h:m:s", "14/11/23 22:13:20"),
            ("ddd dddd MMM MMMM", "Tue Tuesday Nov November"),
            ("hh:mm ap", "10:13 pm"),
            ("h AP", "10 PM"),
            ("'at' HH 'o''clock' zzz z", "at 22 o'clock 000 0"),
            ("t tt ttt", "UTC +0000 +00:00"),
            ("yyyyy yyy y", "2023y 23y y"),
            ("\"q\"", "\"q\""),
            ("H:mm:ss.zzz", "22:13:20.000"),
            ("dd.MM.yyyy", "14.11.2023"),
            ("A a", "PM pm"),
            ("", ""),
            ("''", "'"),
            (SHORT, "14 Nov 2023 22:13:20"),
        ] {
            assert_eq!(format_in(pattern, &time), text, "{pattern}");
        }
        let early = Timestamp::from_second(-1).unwrap().to_zoned_datetime(TimeZone::UTC);
        assert_eq!(format_in(SHORT, &early), "31 Dec 1969 23:59:59");
        assert_eq!(format(SHORT, i64::MAX), "");
    }

    #[test]
    fn short_dates_are_those_of_qt() {
        let at = |text: &str| text.parse::<Timestamp>().unwrap().to_zoned_datetime(TimeZone::UTC);
        let (morning, evening) = (at("2026-03-05T04:07:09Z"), at("2026-03-05T20:30:59Z"));
        let examples = include_str!("../testdata/date-examples.tsv");
        for line in examples.lines() {
            let [name, early, late] = line.split('\t').collect::<Vec<_>>()[..] else { panic!("{line}") };
            assert_eq!([short_in(name, &morning), short_in(name, &evening)], [early, late], "{name}");
        }
        assert!(examples.lines().count() > 900);
        // As the environment names them.
        for (locale, text) in [
            ("de_DE.UTF-8", "05.03.26 04:07"),
            ("de_XX", "05.03.26 04:07"),
            ("sr_RS@latin", "5. 3. 2026. 04:07"),
            ("C.UTF-8", "5 Mar 2026 04:07:09"),
            ("POSIX", "5 Mar 2026 04:07:09"),
            ("xx_YY.UTF-8", "5 Mar 2026 04:07:09"),
            ("", "5 Mar 2026 04:07:09"),
        ] {
            assert_eq!(short_in(locale, &morning), text, "{locale}");
        }
    }

    #[test]
    fn midnight_and_noon_are_twelve() {
        for (seconds, text) in [(0, "12 am"), (43_200, "12 pm"), (46_800, "1 pm")] {
            let time = Timestamp::from_second(seconds).unwrap().to_zoned_datetime(TimeZone::UTC);
            assert_eq!(format_in("h ap", &time), text);
        }
    }
}
