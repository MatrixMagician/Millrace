//! One cookie as Qt reads and writes it. Ported from the `QNetworkCookie` that upstream's
//! `src/base/net/downloadmanager.cpp` and `src/base/preferences.cpp` use.

use reqwest::Url;

/// Name and value are the bytes on the wire.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Entry {
    pub name: Vec<u8>,
    pub value: Vec<u8>,
    pub domain: String,
    pub path: String,
    /// Seconds since the Unix epoch. `None` for a session cookie.
    pub expires: Option<i64>,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: Option<&'static str>,
}

const SAME_SITE: [&str; 3] = ["None", "Lax", "Strict"];
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
const DAY: i64 = 86_400;

impl Entry {
    pub fn is_expired(&self, now: i64) -> bool {
        self.expires.is_some_and(|expires| expires <= now)
    }

    /// Cookies with the same name, domain and path replace each other.
    pub fn same_as(&self, other: &Self) -> bool {
        self.name == other.name && self.domain == other.domain && self.path == other.path
    }

    /// Reads one `Set-Cookie` value. `None` if Qt would drop it.
    pub fn parse(line: &[u8], now: i64) -> Option<Self> {
        let mut fields = line.split(|&byte| byte == b';').map(split_field);
        let (name, value) = fields.next()?;
        let value = value?;
        if name.is_empty() {
            return None;
        }
        let mut entry = Self { name: name.to_vec(), value: value.to_vec(), ..Self::default() };
        for (key, value) in fields {
            let value = value.unwrap_or_default();
            let text = String::from_utf8_lossy(value);
            match key.to_ascii_lowercase().as_slice() {
                b"expires" => entry.expires = parse_date(&text).or(entry.expires),
                b"max-age" => {
                    if let Ok(seconds) = text.parse::<i32>() {
                        entry.expires = Some(if seconds > 0 { now + i64::from(seconds) } else { 0 });
                    }
                }
                b"domain" if !text.is_empty() => {
                    let dot = if text.starts_with('.') { "." } else { "" };
                    entry.domain = format!("{dot}{}", ace(text.strip_prefix('.').unwrap_or(&text))?);
                }
                b"path" => entry.path = if text.starts_with('/') { text.into_owned() } else { String::new() },
                b"secure" => entry.secure = true,
                b"httponly" => entry.http_only = true,
                b"samesite" => {
                    entry.same_site = SAME_SITE.into_iter().find(|known| known.eq_ignore_ascii_case(&text));
                }
                _ => {}
            }
        }
        Some(entry)
    }

    /// `name=value`, as a `Cookie` header carries it. Qt writes nothing for a cookie without a name.
    pub fn pair(&self) -> Vec<u8> {
        if self.name.is_empty() {
            return Vec::new();
        }
        [&self.name[..], b"=", &self.value].concat()
    }

    /// `QNetworkCookie::toRawForm`.
    pub fn raw_form(&self) -> Vec<u8> {
        let mut out = self.pair();
        if out.is_empty() {
            return out;
        }
        let mut push = |text: &str| out.extend_from_slice(text.as_bytes());
        if self.secure {
            push("; secure");
        }
        if self.http_only {
            push("; HttpOnly");
        }
        if let Some(same_site) = self.same_site {
            push("; SameSite=");
            push(same_site);
        }
        if let Some(expires) = self.expires {
            push("; expires=");
            push(&format_date(expires));
        }
        if !self.domain.is_empty() {
            push("; domain=");
            push(&raw_domain(&self.domain));
        }
        if !self.path.is_empty() {
            push("; path=");
            push(&self.path);
        }
        out
    }
}

fn split_field(field: &[u8]) -> (&[u8], Option<&[u8]>) {
    match field.iter().position(|&byte| byte == b'=') {
        Some(at) => (field[..at].trim_ascii(), Some(field[at + 1..].trim_ascii())),
        None => (field.trim_ascii(), None),
    }
}

/// The lower case ASCII form of a host name. `None` if it is not one.
fn ace(domain: &str) -> Option<String> {
    if domain.contains(['/', '\\', '?', '#', '@', ':', '[', '%']) {
        return None;
    }
    Url::parse(&format!("http://{domain}/")).ok()?.host_str().map(str::to_owned)
}

fn raw_domain(domain: &str) -> String {
    let (dot, host) = match domain.strip_prefix('.') {
        Some(host) => (".", host),
        None => ("", domain),
    };
    if host.contains(':') {
        return format!("{dot}[{host}]");
    }
    format!("{dot}{}", ace(host).unwrap_or_default())
}

/// The lenient reading of a cookie date: the parts may come in any common order.
fn parse_date(text: &str) -> Option<i64> {
    let (mut year, mut month, mut day, mut time) = (None, None, None, None);
    let mut year_first = false;
    for token in text.split(|c: char| !c.is_ascii_alphanumeric() && c != ':').filter(|token| !token.is_empty()) {
        if token.contains(':') {
            time = time.or_else(|| parse_time(token));
        } else if let Ok(number) = token.parse::<i64>() {
            if token.len() == 4 && year.is_none() {
                year = Some(number);
                year_first = month.is_none() && day.is_none();
            } else if year_first && month.is_none() {
                month = Some(number);
            } else if day.is_none() {
                day = Some(number);
            } else if year.is_none() && token.len() == 2 {
                year = Some(if number < 70 { 2000 + number } else { 1900 + number });
            }
        } else if month.is_none() {
            let named = |name: &str| token.get(..3).is_some_and(|start| start.eq_ignore_ascii_case(name));
            month = MONTHS.iter().position(|name| named(name)).and_then(|at| i64::try_from(at + 1).ok());
        }
    }
    let (year, month, day) = (year?, month?, day?);
    if !(1601..=999_999).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    Some(days_from_civil(year, month, day) * DAY + time.unwrap_or(0))
}

fn parse_time(token: &str) -> Option<i64> {
    let mut parts = token.split(':').map(|part| part.parse::<i64>().ok());
    let (hour, minute) = (parts.next()??, parts.next()??);
    let second = parts.next().flatten().unwrap_or(0);
    ((0..24).contains(&hour) && (0..60).contains(&minute) && (0..61).contains(&second))
        .then_some(hour * 3600 + minute * 60 + second)
}

/// `ddd, dd-MMM-yyyy hh:mm:ss GMT`.
fn format_date(seconds: i64) -> String {
    let (days, time) = (seconds.div_euclid(DAY), seconds.rem_euclid(DAY));
    let (year, month, day) = civil_from_days(days);
    let name = |names: &[&'static str], at: i64| usize::try_from(at).ok().and_then(|at| names.get(at)).copied();
    format!(
        "{}, {day:02}-{}-{year:04} {:02}:{:02}:{:02} GMT",
        name(&WEEKDAYS, days.rem_euclid(7)).unwrap_or_default(),
        name(&MONTHS, month - 1).unwrap_or_default(),
        time / 3600,
        time / 60 % 60,
        time % 60,
    )
}

// Howard Hinnant's calendar algorithms.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 { month_index + 3 } else { month_index - 9 };
    (year_of_era + era * 400 + i64::from(month <= 2), month, day)
}
