//! The dates of articles and rules. Ported from `parseDate` in upstream's `rss_parser.cpp` and from what
//! `QDateTime::fromString` makes of `Qt::ISODate` and `Qt::RFC2822Date`.

use std::fmt;
use std::sync::LazyLock;

use jiff::civil::{self, Weekday};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};
use regex::{Captures, Regex};

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const DAY_SECONDS: i64 = 24 * 60 * 60;
/// 1970-01-01.
const EPOCH_JULIAN_DAY: i64 = 2_440_588;

/// A moment, and the offset it is written with.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Date {
    unix_ms: i64,
    offset_seconds: i32,
}

/// Two dates are equal if they are the same moment, as in Qt.
impl PartialEq for Date {
    fn eq(&self, other: &Self) -> bool {
        self.unix_ms == other.unix_ms
    }
}

impl Eq for Date {}

impl Ord for Date {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.unix_ms.cmp(&other.unix_ms)
    }
}

impl PartialOrd for Date {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Date {
    /// `Qt::RFC2822Date`.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let seconds = self.unix_ms.div_euclid(1000) + i64::from(self.offset_seconds);
        let time = Timestamp::from_second(seconds).unwrap_or(Timestamp::MAX).to_zoned_datetime(TimeZone::UTC);
        let sign = if self.offset_seconds < 0 { '-' } else { '+' };
        let minutes = self.offset_seconds.unsigned_abs() / 60;
        let month = MONTHS[usize::from(time.month().unsigned_abs()) - 1];
        write!(formatter, "{:02} {month} {:04} ", time.day(), time.year())?;
        write!(formatter, "{:02}:{:02}:{:02} ", time.hour(), time.minute(), time.second())?;
        write!(formatter, "{sign}{:02}{:02}", minutes / 60, minutes % 60)
    }
}

impl Date {
    pub fn now() -> Self {
        let now = ZonedDateTime::now();
        Self { unix_ms: now.timestamp().as_millisecond(), offset_seconds: now.offset().seconds() }
    }

    pub fn unix_ms(self) -> i64 {
        self.unix_ms
    }

    /// Counts midnights, each date in its own time zone, as `QDateTime::daysTo` does.
    pub fn days_until(self, later: Self) -> i64 {
        let day = |date: Self| (date.unix_ms.div_euclid(1000) + i64::from(date.offset_seconds)).div_euclid(DAY_SECONDS);
        day(later) - day(self)
    }

    pub fn just_before(self) -> Self {
        Self { unix_ms: self.unix_ms - 1, ..self }
    }

    pub fn plus_days(self, days: i32) -> Self {
        Self { unix_ms: self.unix_ms + i64::from(days) * DAY_SECONDS * 1000, ..self }
    }

    fn new(date: civil::Date, second_of_day: i64, offset_seconds: i32) -> Option<Self> {
        let midnight = date.to_zoned_datetime(TimeZone::UTC).ok()?.timestamp().as_second();
        let seconds = midnight + second_of_day - i64::from(offset_seconds);
        Some(Self { unix_ms: seconds * 1000, offset_seconds })
    }

    /// The date of an RSS article, in UTC. `now` stands in for most that cannot be read, and `None` for the rest.
    pub fn from_feed(text: &str, now: Self) -> Option<Self> {
        static USUAL: LazyLock<Regex> = LazyLock::new(|| {
            pattern(
                r"^(?:([A-Z][a-z]+),\s*)?(?<day>\d{1,2})(\s+|-)(?<month>[^-\s]+)(\s+|-)(?<year>\d{2,4})\s+(?<hour>\d\d):(?<minute>\d\d)(?::(?<second>\d\d))?\s+(?<zone>\S+)$",
            )
        });
        static OBSOLETE: LazyLock<Regex> = LazyLock::new(|| {
            pattern(
                r"^[A-Z][a-z]+\s+(?<month>\S+)\s+(?<day>\d\d)\s+(?<hour>\d\d):(?<minute>\d\d):(?<second>\d\d)\s+(?<year>\d{4})$",
            )
        });
        let text = text.trim();
        let parts = match USUAL.captures(text) {
            Some(parts) if (&parts[3] == "-") != (&parts[5] == "-") => return Some(now),
            Some(parts) => parts,
            None => match OBSOLETE.captures(text) {
                Some(parts) => parts,
                None => return Some(now),
            },
        };
        let offset = match parts.name("zone") {
            Some(zone) => zone_offset(zone.as_str())?,
            None => 0,
        };
        Some(Self::from_parts(&parts, offset).unwrap_or(now))
    }

    fn from_parts(parts: &Captures<'_>, offset: i64) -> Option<Self> {
        let year = &parts["year"];
        let century = match (year.len(), number(year)) {
            (2, year) if year < 50 => 2000,
            (2 | 3, _) => 1900,
            _ => 0,
        };
        let month = MONTHS.iter().position(|month| *month == &parts["month"])? + 1;
        let date = civil_date(number(year) + century, i64::try_from(month).ok()?, number(&parts["day"]))?;
        let (hour, minute) = (number(&parts["hour"]), number(&parts["minute"]));
        let second = parts.name("second").map_or(0, |second| number(second.as_str()));
        let is_leap = second == 60;
        let second = if is_leap { 59 } else { second };
        // Qt takes midnight for a time that does not exist.
        let time = seconds_of(hour, minute, second).unwrap_or(0);
        if is_leap && (hour * 3600 + minute * 60 + 60 - offset).rem_euclid(DAY_SECONDS) != 0 {
            return None;
        }
        Self::new(date, time - offset, 0)
    }

    /// `Qt::ISODate`. Without a zone it is the time of the computer.
    pub fn from_iso(text: &str) -> Option<Self> {
        static FORM: LazyLock<Regex> = LazyLock::new(|| {
            pattern(
                r"^(\d{4})-(\d\d)-(\d\d)(?:[Tt ](\d\d):(\d\d)(?::(\d\d)(?:[.,](\d+))?)?(?:([Zz])|([+-])(\d\d)(?::?(\d\d))?)?)?$",
            )
        });
        let parts = FORM.captures(text)?;
        let part = |index: usize| parts.get(index).map_or(0, |part| number(part.as_str()));
        let date = civil_date(part(1), part(2), part(3))?;
        let time = match (part(4), part(5), part(6)) {
            (24, 0, 0) => DAY_SECONDS,
            (hour, minute, second) => seconds_of(hour, minute, second)?,
        };
        if parts.get(8).is_none() && parts.get(9).is_none() {
            let local = date.to_datetime(civil::Time::midnight()) + jiff::Span::new().seconds(time);
            let local = local.to_zoned_datetime(TimeZone::system()).ok()?;
            let unix_ms = local.timestamp().as_millisecond();
            return Some(Self { unix_ms, offset_seconds: local.offset().seconds() });
        }
        let offset = part(10) * 3600 + part(11) * 60;
        let offset = if parts.get(9).is_some_and(|sign| sign.as_str() == "-") { -offset } else { offset };
        let mut date = Self::new(date, time, i32::try_from(offset).ok()?)?;
        // Only the first three digits count for milliseconds.
        let fraction: String =
            parts.get(7).map_or("", |part| part.as_str()).chars().chain("000".chars()).take(3).collect();
        date.unix_ms += number(&fraction);
        Some(date)
    }

    /// In UTC. Upstream loses the offset here and so moves a date that has one.
    pub fn to_stored(self) -> mr_config::DateTime {
        let day = DAY_SECONDS * 1000;
        let milliseconds = u32::try_from(self.unix_ms.rem_euclid(day)).expect("a day has fewer milliseconds");
        mr_config::DateTime { julian_day: self.unix_ms.div_euclid(day) + EPOCH_JULIAN_DAY, milliseconds, is_utc: true }
    }

    pub fn from_stored(stored: mr_config::DateTime) -> Option<Self> {
        let days = stored.julian_day.checked_sub(EPOCH_JULIAN_DAY)?;
        let milliseconds = days.checked_mul(DAY_SECONDS * 1000)?.checked_add(stored.milliseconds.into())?;
        let as_utc = Timestamp::from_millisecond(milliseconds).ok()?.to_zoned_datetime(TimeZone::UTC);
        if stored.is_utc {
            return Some(Self { unix_ms: milliseconds, offset_seconds: 0 });
        }
        let local = as_utc.datetime().to_zoned_datetime(TimeZone::system()).ok()?;
        Some(Self { unix_ms: local.timestamp().as_millisecond(), offset_seconds: local.offset().seconds() })
    }

    /// `Qt::RFC2822Date`. The day of the week has to be right.
    pub fn from_rfc2822(text: &str) -> Option<Self> {
        static USUAL: LazyLock<Regex> = LazyLock::new(|| {
            pattern(
                r"^(?:(?<weekday>[A-Z][a-z]{2}),\s*)?(?<day>\d{1,2})\s+(?<month>[A-Z][a-z]{2})\s+(?<year>\d{2,4})\s+(?<hour>\d\d):(?<minute>\d\d)(?::(?<second>\d\d))?(?:\s+(?<zone>[+-]\d{4}))?$",
            )
        });
        static OBSOLETE: LazyLock<Regex> = LazyLock::new(|| {
            pattern(
                r"^(?<weekday>[A-Z][a-z]{2})\s+(?<month>[A-Z][a-z]{2})\s+(?<day>\d{1,2})\s+(?<hour>\d\d):(?<minute>\d\d)(?::(?<second>\d\d))?\s+(?<year>\d{4})(?:\s+(?<zone>[+-]\d{4}))?$",
            )
        });
        let text = text.trim();
        let parts = USUAL.captures(text).or_else(|| OBSOLETE.captures(text))?;
        let month = MONTHS.iter().position(|month| *month == &parts["month"])? + 1;
        let date = civil_date(number(&parts["year"]), i64::try_from(month).ok()?, number(&parts["day"]))?;
        if parts.name("weekday").is_some_and(|name| name.as_str() != short_name(date.weekday())) {
            return None;
        }
        let second = parts.name("second").map_or(0, |second| number(second.as_str()));
        let time = seconds_of(number(&parts["hour"]), number(&parts["minute"]), second)?;
        let offset = parts.name("zone").map_or(Some(0), |zone| zone_offset(zone.as_str()))?;
        Self::new(date, time, i32::try_from(offset).ok()?)
    }
}

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("the pattern is valid")
}

/// Of a few digits. `\d` also matches those of other scripts, which count as 0 in Qt.
fn number(digits: &str) -> i64 {
    digits.parse().unwrap_or(0)
}

fn civil_date(year: i64, month: i64, day: i64) -> Option<civil::Date> {
    civil::Date::new(i16::try_from(year).ok()?, i8::try_from(month).ok()?, i8::try_from(day).ok()?).ok()
}

fn seconds_of(hour: i64, minute: i64, second: i64) -> Option<i64> {
    (hour < 24 && minute < 60 && second < 60).then_some((hour * 60 + minute) * 60 + second)
}

fn short_name(day: Weekday) -> &'static str {
    match day {
        Weekday::Monday => "Mon",
        Weekday::Tuesday => "Tue",
        Weekday::Wednesday => "Wed",
        Weekday::Thursday => "Thu",
        Weekday::Friday => "Fri",
        Weekday::Saturday => "Sat",
        Weekday::Sunday => "Sun",
    }
}

/// Seconds east of UTC. A name that means nothing counts as UTC, and what is not a name as `None`.
fn zone_offset(zone: &str) -> Option<i64> {
    if let Some(digits) = zone.strip_prefix(['+', '-']).filter(|rest| rest.len() == 4)
        && digits.bytes().all(|byte| byte.is_ascii_digit())
    {
        let (hours, minutes) = (number(&digits[..2]), number(&digits[2..]));
        let offset = hours * 3600 + minutes * 60;
        return (minutes < 60).then_some(if zone.starts_with('-') { -offset } else { offset });
    }
    let hours = match zone {
        "EDT" => -4,
        "EST" | "CDT" => -5,
        "CST" | "MDT" => -6,
        "MST" | "PDT" => -7,
        "PST" => -8,
        _ => 0,
    };
    zone.bytes().all(|byte| byte.is_ascii_alphabetic()).then_some(hours * 3600)
}
