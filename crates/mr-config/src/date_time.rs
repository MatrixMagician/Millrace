use crate::store::Setting;
use crate::value::Value;

/// A `QDateTime` as `QSettings` stores it, in `@DateTime(...)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DateTime {
    /// 1970-01-01 is day 2,440,588.
    pub julian_day: i64,
    /// Since midnight.
    pub milliseconds: u32,
    /// False for the time zone of the computer.
    pub is_utc: bool,
}

/// `QMetaType::QDateTime`, and that the value is not null.
const HEAD: [u8; 5] = [0, 0, 0, 16, 0];

impl Setting for DateTime {
    fn from_value(value: &Value) -> Option<Self> {
        let Value::Opaque(text) = value else { return None };
        let payload = text.strip_prefix("@DateTime(")?.strip_suffix(')')?;
        let bytes: Vec<u8> = payload.chars().map(|c| u8::try_from(c).ok()).collect::<Option<_>>()?;
        let (day, rest) = bytes.strip_prefix(&HEAD)?.split_first_chunk()?;
        let (milliseconds, zone) = rest.split_first_chunk()?;
        let is_utc = match zone {
            [0] => false,
            [1] => true,
            // An offset or a named time zone, which upstream does not store.
            _ => return None,
        };
        Some(Self { julian_day: i64::from_be_bytes(*day), milliseconds: u32::from_be_bytes(*milliseconds), is_utc })
    }

    fn to_value(&self) -> Value {
        let (day, milliseconds) = (self.julian_day.to_be_bytes(), self.milliseconds.to_be_bytes());
        let bytes = [&HEAD[..], &day, &milliseconds, &[u8::from(self.is_utc)]].concat();
        Value::Opaque(format!("@DateTime({})", bytes.into_iter().map(char::from).collect::<String>()))
    }
}

#[cfg(test)]
mod tests {
    use super::DateTime;
    use crate::Settings;
    use crate::store::Setting;

    #[test]
    fn reads_and_writes_the_lines_of_upstream() {
        // Written by qBittorrent 5.3.1 at 13:14:25 and at 13:13:58 on 2026-12-24.
        let lines = [
            (r"lastUpdateTime=@DateTime(\0\0\0\x10\0\0\0\0\0\0%\x8e\xd7\x2\xd7Q\x99\0)", 47_665_561),
            (r#"lastUpdateTime="@DateTime(\0\0\0\x10\0\0\0\0\0\0%\x8e\xd7\x2\xd7;\xd3\0)""#, 47_659_987),
        ];
        for (line, milliseconds) in lines {
            let file = format!("[DNSUpdater]\n{line}\n");
            let mut settings = Settings::parse(file.as_bytes());
            let value = settings.0.get_mut("DNSUpdater/lastUpdateTime").unwrap();
            let time = DateTime::from_value(value).unwrap();
            assert_eq!(time, DateTime { julian_day: 2_461_399, milliseconds, is_utc: false });
            *value = time.to_value();
            assert_eq!(String::from_utf8(settings.to_bytes()).unwrap().trim(), file.trim());
        }
    }
}
