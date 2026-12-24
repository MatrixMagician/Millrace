use std::collections::BTreeMap;

use crate::store::Setting;
use crate::{DateTime, Value};

const BOOL: u32 = 1;
const INT: u32 = 2;
const UINT: u32 = 3;
const LONG_LONG: u32 = 4;
const ULONG_LONG: u32 = 5;
const VARIANT_MAP: u32 = 8;
const STRING: u32 = 10;
const STRING_LIST: u32 = 11;
const TIME: u32 = 15;
const DATE_TIME: u32 = 16;
const VARIANT_HASH: u32 = 28;
const USHORT: u32 = 133;

/// The `QVariant` shapes that upstream stores as `@Variant(...)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Variant {
    /// `Stats/AllStats` holds the all-time transfer totals this way.
    IntegerHash(BTreeMap<String, i64>),
    /// `Preferences/Downloads/ScanDirsV2`, the watched folders before qBittorrent 4.4.
    MixedHash(BTreeMap<String, HashItem>),
    /// Categories and their save paths, before qBittorrent 4.4. `None` is Qt's null string.
    TextMap(BTreeMap<String, Option<String>>),
    /// `Network/Proxy/Port`.
    UShort(u16),
    /// Milliseconds since midnight, or -1 for a time that does not exist. The scheduler has two.
    Time(i32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HashItem {
    Integer(i32),
    Text(String),
}

impl Variant {
    /// Reads `QDataStream` version `Qt_4_0`, the version `QSettings` uses.
    /// Returns `None` for any other shape.
    pub(crate) fn decode(bytes: &[u8]) -> Option<Self> {
        let mut input = Input(bytes, false);
        let variant = match input.u32()? {
            VARIANT_HASH => {
                let start = input.0;
                match input.hash(Input::integer) {
                    Some(hash) => Self::IntegerHash(hash),
                    None => {
                        input = Input(start, false);
                        Self::MixedHash(input.hash(Input::item)?)
                    }
                }
            }
            VARIANT_MAP => Self::TextMap(input.text_map()?),
            USHORT => Self::UShort(u16::from_be_bytes(input.take(2)?.try_into().ok()?)),
            TIME => Self::Time(i32::from_be_bytes(input.take(4)?.try_into().ok()?)),
            _ => return None,
        };
        input.0.is_empty().then_some(variant)
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        let tagged = |tag: u32, payload: &[u8]| [&tag.to_be_bytes(), payload].concat();
        match self {
            Self::IntegerHash(hash) => {
                tagged(VARIANT_HASH, &encode_hash(hash, |value| tagged(LONG_LONG, &value.to_be_bytes())))
            }
            Self::MixedHash(hash) => {
                let encode = |item: &HashItem| match item {
                    HashItem::Integer(number) => tagged(INT, &number.to_be_bytes()),
                    HashItem::Text(text) => tagged(STRING, &encode_text(text)),
                };
                tagged(VARIANT_HASH, &encode_hash(hash, encode))
            }
            Self::TextMap(map) => tagged(VARIANT_MAP, &encode_map(map)),
            Self::UShort(number) => tagged(USHORT, &number.to_be_bytes()),
            Self::Time(milliseconds) => tagged(TIME, &milliseconds.to_be_bytes()),
        }
    }
}

/// A hash of hashes, which held the RSS rules before qBittorrent 4.1. `Setting` converts the items as `QVariant` does.
pub struct NestedHash(pub BTreeMap<String, BTreeMap<String, Value>>);

/// An item to write into a file with a hash of hashes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileItem {
    Flag(bool),
    Integer(i32),
    Text(String),
    Texts(Vec<String>),
    Time(Option<DateTime>),
}

impl FileItem {
    fn encode(&self) -> Vec<u8> {
        match self {
            Self::Flag(flag) => flagged(BOOL, &[u8::from(*flag)]),
            Self::Integer(number) => flagged(INT, &number.to_be_bytes()),
            Self::Text(text) => flagged(STRING, &encode_text(text)),
            Self::Texts(texts) => {
                let texts_bytes = texts.iter().flat_map(|text| encode_text(text));
                flagged(STRING_LIST, &length(texts.len()).into_iter().chain(texts_bytes).collect::<Vec<_>>())
            }
            Self::Time(time) => {
                let parts = time.and_then(|time| Some((u32::try_from(time.julian_day).ok()?, time)));
                let (day, milliseconds, zone) = parts.map_or((0, u32::MAX, 0xff), |(day, time)| {
                    (day, time.milliseconds, if time.is_utc { 2 } else { 0xff })
                });
                flagged(DATE_TIME, &[&day.to_be_bytes()[..], &milliseconds.to_be_bytes(), &[zone]].concat())
            }
        }
    }
}

/// Since version `Qt_4_2`, a flag for null follows the type.
fn flagged(tag: u32, payload: &[u8]) -> Vec<u8> {
    [&tag.to_be_bytes()[..], &[0], payload].concat()
}

impl NestedHash {
    pub fn from_value(value: &Value) -> Option<Self> {
        let Value::Opaque(text) = value else { return None };
        let payload = text.strip_prefix("@Variant(")?.strip_suffix(')')?;
        let bytes: Vec<u8> = payload.chars().map(|c| u8::try_from(c).ok()).collect::<Option<_>>()?;
        let mut input = Input(&bytes, false);
        let hashes = (input.tag()? == VARIANT_HASH).then(|| input.hash(Input::values))??;
        input.0.is_empty().then_some(Self(hashes))
    }

    /// Reads a file in `QDataStream` version `Qt_4_5`. As in Qt, more may follow.
    pub fn from_file(data: &[u8]) -> Option<Self> {
        Input(data, true).hash(Input::values).map(Self)
    }

    pub fn to_file(hashes: &BTreeMap<String, BTreeMap<String, FileItem>>) -> Vec<u8> {
        encode_hash(hashes, |hash| flagged(VARIANT_HASH, &encode_hash(hash, FileItem::encode)))
    }
}

fn encode_hash<T>(hash: &BTreeMap<String, T>, encode: impl Fn(&T) -> Vec<u8>) -> Vec<u8> {
    let mut out = length(hash.len()).to_vec();
    for (key, value) in hash {
        out.extend(encode_text(key));
        out.extend(encode(value));
    }
    out
}

fn encode_map(map: &BTreeMap<String, Option<String>>) -> Vec<u8> {
    let mut out = length(map.len()).to_vec();
    for (key, value) in map {
        out.extend(encode_text(key));
        out.extend(STRING.to_be_bytes());
        out.extend(value.as_deref().map_or(NULL_TEXT.to_be_bytes().to_vec(), encode_text));
    }
    out
}

/// Stands where the length of a string would.
const NULL_TEXT: u32 = u32::MAX;

fn encode_text(text: &str) -> Vec<u8> {
    let units: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
    [&length(units.len())[..], &units].concat()
}

fn length(length: usize) -> [u8; 4] {
    u32::try_from(length).expect("a settings value is far below 4 GiB").to_be_bytes()
}

/// The bytes left, and whether a flag for null follows each type.
struct Input<'a>(&'a [u8], bool);

impl<'a> Input<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(count)?;
        self.0 = tail;
        Some(head)
    }

    fn hash<T>(&mut self, item: impl Fn(&mut Self) -> Option<T>) -> Option<BTreeMap<String, T>> {
        let count = self.u32()?;
        let mut hash = BTreeMap::new();
        for _ in 0..count {
            let key = self.text()??;
            hash.insert(key, item(self)?);
        }
        Some(hash)
    }

    fn item(&mut self) -> Option<HashItem> {
        Some(match self.u32()? {
            INT => HashItem::Integer(i32::from_be_bytes(self.take(4)?.try_into().ok()?)),
            STRING => HashItem::Text(self.text()?.unwrap_or_default()),
            _ => return None,
        })
    }

    /// The type of a variant.
    fn tag(&mut self) -> Option<u32> {
        let tag = self.u32()?;
        if self.1 {
            self.take(1)?;
        }
        Some(tag)
    }

    fn values(&mut self) -> Option<BTreeMap<String, Value>> {
        (self.tag()? == VARIANT_HASH).then(|| self.hash(Self::value))?
    }

    fn value(&mut self) -> Option<Value> {
        Some(match self.tag()? {
            BOOL => Value::String((self.take(1)? != [0]).to_string()),
            INT => Value::String(i32::from_be_bytes(self.take(4)?.try_into().ok()?).to_string()),
            STRING => Value::String(self.text()?.unwrap_or_default()),
            STRING_LIST => {
                let count = self.u32()?;
                let texts = (0..count).map(|_| self.text().map(|text| Value::String(text.unwrap_or_default())));
                Value::List(texts.collect::<Option<_>>()?)
            }
            DATE_TIME => {
                let (day, milliseconds) = (self.u32()?, self.u32()?);
                let is_utc = match self.take(1)? {
                    // Standard time, summer time or not known which.
                    [0 | 1 | 0xff] => false,
                    // Qt drops an offset when it writes one, and reads the time as UTC.
                    [2 | 3] => true,
                    _ => return None,
                };
                if day == 0 || milliseconds == u32::MAX {
                    return Some(Value::Invalid);
                }
                DateTime { julian_day: day.into(), milliseconds, is_utc }.to_value()
            }
            _ => return None,
        })
    }

    fn text_map(&mut self) -> Option<BTreeMap<String, Option<String>>> {
        let count = self.u32()?;
        let mut map = BTreeMap::new();
        for _ in 0..count {
            let key = self.text()??;
            if self.u32()? != STRING {
                return None;
            }
            map.insert(key, self.text()?);
        }
        Some(map)
    }

    /// The inner `None` is Qt's null string.
    fn text(&mut self) -> Option<Option<String>> {
        let length = self.u32()?;
        if length == NULL_TEXT {
            return Some(None);
        }
        let bytes = self.take(usize::try_from(length).ok()?)?;
        let units: Option<Vec<u16>> =
            bytes.chunks(2).map(|unit| Some(u16::from_be_bytes(unit.try_into().ok()?))).collect();
        String::from_utf16(&units?).ok().map(Some)
    }

    /// A variant of any integer type. Upstream has changed the type over time.
    fn integer(&mut self) -> Option<i64> {
        Some(match self.u32()? {
            INT => i32::from_be_bytes(self.take(4)?.try_into().ok()?).into(),
            UINT => self.u32()?.into(),
            LONG_LONG => i64::from_be_bytes(self.take(8)?.try_into().ok()?),
            ULONG_LONG => i64::try_from(u64::from_be_bytes(self.take(8)?.try_into().ok()?)).ok()?,
            _ => return None,
        })
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }
}

#[cfg(test)]
mod tests {
    use super::{HashItem, Variant};

    #[test]
    fn a_hash_of_numbers_and_texts() {
        let items = [("/a".to_owned(), HashItem::Integer(0)), ("/\u{e9}".to_owned(), HashItem::Text("/b".to_owned()))];
        let hash = Variant::MixedHash(items.into());
        let bytes = hash.encode();
        // The type, the count, and the first key with its type and value.
        let start = [0, 0, 0, 28, 0, 0, 0, 2, 0, 0, 0, 4, 0, b'/', 0, b'a', 0, 0, 0, 2, 0, 0, 0, 0];
        assert_eq!(bytes[..start.len()], start);
        assert_eq!(Variant::decode(&bytes), Some(hash));
        assert_eq!(Variant::decode(&bytes[..bytes.len() - 1]), None);
    }

    #[test]
    fn a_null_text_in_a_hash_is_empty() {
        // One entry: the key `a` and a string whose length is Qt's mark for null.
        let bytes = [0, 0, 0, 28, 0, 0, 0, 1, 0, 0, 0, 2, 0, b'a', 0, 0, 0, 10, 0xff, 0xff, 0xff, 0xff];
        let expected = [("a".to_owned(), HashItem::Text(String::new()))];
        assert_eq!(Variant::decode(&bytes), Some(Variant::MixedHash(expected.into())));
    }
}
