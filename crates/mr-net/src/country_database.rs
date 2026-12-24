//! Reads a database of countries by address in the format of MaxMind. Ported from upstream's
//! `src/base/net/geoipdatabase.cpp`, with its limits and texts.

use std::collections::HashMap;
use std::net::IpAddr;

pub(crate) const MAX_SIZE: usize = 64 * 1024 * 1024;
const MAX_METADATA_SIZE: usize = 128 * 1024;
const METADATA_MARK: &[u8] = b"\xab\xcd\xefMaxMind.com";
const SEPARATOR: [u8; 16] = [0; 16];
/// Two numbers of 24 bits, the only size that upstream reads.
const NODE_SIZE: usize = 6;

pub(crate) struct Database {
    data: Vec<u8>,
    node_count: usize,
    pub kind: String,
    /// Seconds since the Unix epoch.
    pub build_time: u64,
}

#[derive(Debug, PartialEq)]
enum Field {
    Text(String),
    U16(u16),
    U32(u32),
    U64(u64),
    Map(HashMap<String, Field>),
    List,
    /// A type that nothing here asks for.
    Other,
}

impl Database {
    /// The error is upstream's text.
    pub fn parse(data: Vec<u8>) -> Result<Self, String> {
        if data.is_empty() || data.len() > MAX_SIZE {
            return Err("Unsupported database file size.".to_owned());
        }
        let metadata = read_metadata(&data).unwrap_or_default();
        let missing = |key: &str| format!("Metadata error: '{key}' entry not found.");
        let invalid = |key: &str| format!("Metadata error: '{key}' entry has invalid type.");
        let small = |key: &str| match metadata.get(key) {
            Some(Field::U16(number)) => Ok(*number),
            Some(_) => Err(invalid(key)),
            None => Err(missing(key)),
        };
        let major = small("binary_format_major_version")?;
        let minor = small("binary_format_minor_version")?;
        if major != 2 {
            return Err(format!("Unsupported database version: {major}.{minor}"));
        }
        let ip_version = small("ip_version")?;
        if ip_version != 6 {
            return Err(format!("Unsupported IP version: {ip_version}"));
        }
        let record_size = small("record_size")?;
        if record_size != 24 {
            return Err(format!("Unsupported record size: {record_size}"));
        }
        let node_count = match metadata.get("node_count") {
            Some(Field::U32(count)) => *count as usize,
            Some(_) => return Err(invalid("node_count")),
            None => return Err(missing("node_count")),
        };
        let kind = match metadata.get("database_type") {
            Some(Field::Text(kind)) => kind.clone(),
            Some(_) => return Err(invalid("database_type")),
            None => return Err(missing("database_type")),
        };
        let build_time = match metadata.get("build_epoch") {
            Some(Field::U64(time)) => *time,
            Some(_) => return Err(invalid("build_epoch")),
            None => return Err(missing("build_epoch")),
        };
        if metadata.get("languages").is_some_and(|field| *field != Field::List) {
            return Err(invalid("languages"));
        }
        if metadata.get("description").is_some_and(|field| !matches!(field, Field::Map(_))) {
            return Err(invalid("description"));
        }
        let index_size = node_count * NODE_SIZE;
        if data.get(index_size..index_size + SEPARATOR.len()) != Some(&SEPARATOR) {
            return Err("Database corrupted: no data section found.".to_owned());
        }
        Ok(Self { data, node_count, kind, build_time })
    }

    /// The ISO 3166-1 code of the country, if the database knows it.
    pub fn country(&self, address: IpAddr) -> Option<String> {
        let address = match address {
            IpAddr::V4(address) => address.to_ipv6_mapped(),
            IpAddr::V6(address) => address,
        };
        let bits = u128::from(address);
        let mut node = 0;
        for shift in (0..128).rev() {
            let side = usize::from(bits >> shift & 1 == 1);
            let start = node * NODE_SIZE + side * 3;
            let record = self.data.get(start..start + 3)?;
            node = record.iter().fold(0, |number, byte| number << 8 | usize::from(*byte));
            if node >= self.node_count {
                break;
            }
        }
        // The number of nodes stands for no entry. Greater ones count from there, separator included.
        let offset = node.checked_sub(self.node_count).filter(|offset| *offset > 0)?;
        let index_size = self.node_count * NODE_SIZE;
        let mut entry = Reader::new(&self.data, index_size + offset, index_size + SEPARATOR.len()).map()?;
        let Field::Map(mut country) = entry.remove("country")? else { return None };
        match country.remove("iso_code")? {
            Field::Text(code) => Some(code),
            _ => None,
        }
    }
}

fn read_metadata(data: &[u8]) -> Option<HashMap<String, Field>> {
    let tail = data.len().saturating_sub(MAX_METADATA_SIZE);
    let mark = data[tail..].windows(METADATA_MARK.len()).rposition(|window| window == METADATA_MARK)?;
    let start = tail + mark + METADATA_MARK.len();
    Reader::new(data, start, start).map()
}

struct Reader<'a> {
    data: &'a [u8],
    offset: usize,
    /// Where pointers count from.
    base: usize,
    /// How many more fields to read. Pointers could make a small file stand for an endless one.
    budget: u32,
    depth: u32,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8], offset: usize, base: usize) -> Self {
        Self { data, offset, base, budget: 10_000, depth: 0 }
    }

    fn map(mut self) -> Option<HashMap<String, Field>> {
        match self.field()? {
            Field::Map(map) => Some(map),
            _ => None,
        }
    }

    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let bytes = self.data.get(self.offset..self.offset.checked_add(count)?)?;
        self.offset += count;
        Some(bytes)
    }

    fn number(&mut self, size: usize) -> Option<u64> {
        Some(self.take(size)?.iter().fold(0, |number, byte| number << 8 | u64::from(*byte)))
    }

    /// `None` for damage and for a type that upstream does not read.
    fn field(&mut self) -> Option<Field> {
        const MAX_DEPTH: u32 = 32;
        self.budget = self.budget.checked_sub(1)?;
        if self.depth == MAX_DEPTH {
            return None;
        }
        self.depth += 1;
        let field = self.any_field();
        self.depth -= 1;
        field
    }

    fn any_field(&mut self) -> Option<Field> {
        const POINTER: usize = 1;
        let control = self.number(1)? as usize;
        if control >> 5 != POINTER {
            return self.plain_field(control);
        }
        let high = control & 7;
        let target = match control >> 3 & 3 {
            0 => (high << 8) + self.number(1)? as usize,
            1 => (high << 16) + self.number(2)? as usize + 2048,
            2 => (high << 24) + self.number(3)? as usize + 526_336,
            _ => self.number(4)? as usize,
        };
        let next = std::mem::replace(&mut self.offset, self.base + target);
        let control = self.number(1)? as usize;
        // A pointer to a pointer is not allowed.
        let field = if control >> 5 == POINTER { None } else { self.plain_field(control) };
        self.offset = next;
        field
    }

    fn plain_field(&mut self, control: usize) -> Option<Field> {
        let kind = match control >> 5 {
            0 => 7 + self.number(1)?,
            kind => kind as u64,
        };
        let size = match control & 31 {
            29 => 29 + self.number(1)? as usize,
            30 => 285 + self.number(2)? as usize,
            31 => 65_821 + self.number(3)? as usize,
            size => size,
        };
        Some(match kind {
            2 => Field::Text(String::from_utf8_lossy(self.take(size)?).into_owned()),
            5 => Field::U16(self.number(size)?.try_into().ok()?),
            6 => Field::U32(self.number(size)?.try_into().ok()?),
            9 if size <= 8 => Field::U64(self.number(size)?),
            7 => {
                let mut map = HashMap::new();
                for _ in 0..size {
                    let Field::Text(key) = self.field()? else { return None };
                    map.insert(key, self.field()?);
                }
                Field::Map(map)
            }
            11 => {
                for _ in 0..size {
                    self.field()?;
                }
                Field::List
            }
            // Floating point numbers, bytes and signed integers.
            3 | 4 | 8 | 15 => {
                self.take(size)?;
                Field::Other
            }
            // The size of a boolean is its value.
            14 => Field::Other,
            _ => return None,
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::{Database, MAX_SIZE, METADATA_MARK};

    /// See `testdata/countries.py`.
    pub const COUNTRIES: &[u8] = include_bytes!("../testdata/countries.mmdb");

    /// The database with other bytes in one place of the metadata.
    pub fn with(old: &[u8], new: &[u8]) -> Vec<u8> {
        let place = COUNTRIES.windows(old.len()).rposition(|window| window == old).expect("the database has it");
        [&COUNTRIES[..place], new, &COUNTRIES[place + old.len()..]].concat()
    }

    fn error(data: Vec<u8>) -> String {
        Database::parse(data).err().unwrap_or_default()
    }

    #[test]
    fn finds_the_country_of_an_address() {
        let database = Database::parse(COUNTRIES.to_vec()).unwrap();
        assert_eq!((database.kind.as_str(), database.build_time), ("DBIP-Country-Lite", 1_764_590_400));
        let cases = [
            ("127.0.0.1", Some("DE")),
            ("::ffff:127.255.0.9", Some("DE")),
            ("2001:db8:1::5", Some("FR")),
            ("10.1.2.3", None),
            ("128.0.0.1", None),
            ("::1", None),
        ];
        for (address, country) in cases {
            assert_eq!(database.country(address.parse().unwrap()).as_deref(), country, "{address}");
        }
    }

    #[test]
    fn says_why_a_database_is_of_no_use() {
        assert_eq!(error(Vec::new()), "Unsupported database file size.");
        assert_eq!(error(vec![0; MAX_SIZE + 1]), "Unsupported database file size.");
        assert_eq!(error(b"junk".to_vec()), "Metadata error: 'binary_format_major_version' entry not found.");
        let cases: [(&[u8], &[u8], &str); 8] = [
            (b"major_version\xa1\x02", b"major_version\xa1\x03", "Unsupported database version: 3.0"),
            (
                b"major_version\xa1\x02",
                b"major_version\xc1\x02",
                "Metadata error: 'binary_format_major_version' entry has invalid type.",
            ),
            (b"ip_version\xa1\x06", b"ip_version\xa1\x04", "Unsupported IP version: 4"),
            (b"record_size\xa1\x18", b"record_size\xa1\x1c", "Unsupported record size: 28"),
            (b"node_count", b"node_c0unt", "Metadata error: 'node_count' entry not found."),
            (b"database_type", b"database_typo", "Metadata error: 'database_type' entry not found."),
            (b"build_epoch", b"build_ep0ch", "Metadata error: 'build_epoch' entry not found."),
            (b"languages\x01\x04\x42en", b"languages\x42en", "Metadata error: 'languages' entry has invalid type."),
        ];
        for (old, new, text) in cases {
            assert_eq!(error(with(old, new)), text);
        }
        let mut damaged = COUNTRIES.to_vec();
        let metadata = damaged.windows(METADATA_MARK.len()).rposition(|window| window == METADATA_MARK).unwrap();
        damaged[..metadata].fill(1);
        assert_eq!(error(damaged), "Database corrupted: no data section found.");
    }

    #[test]
    fn damage_never_ends_in_a_panic() {
        let addresses = ["127.0.0.1", "2001:db8::1", "10.0.0.1"].map(|address| address.parse().unwrap());
        for place in 0..COUNTRIES.len() {
            for byte in [0x00, 0x1f, 0x2f, 0x3f, 0x5f, 0xe1, 0xff] {
                let mut data = COUNTRIES.to_vec();
                data[place] = byte;
                if let Ok(database) = Database::parse(data) {
                    for address in addresses {
                        database.country(address);
                    }
                }
            }
            let _ = Database::parse(COUNTRIES[..place].to_vec());
        }
    }
}
