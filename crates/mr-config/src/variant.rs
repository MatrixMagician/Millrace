use std::collections::BTreeMap;

const INT: u32 = 2;
const UINT: u32 = 3;
const LONG_LONG: u32 = 4;
const ULONG_LONG: u32 = 5;
const TIME: u32 = 15;
const VARIANT_HASH: u32 = 28;
const USHORT: u32 = 133;

/// The `QVariant` shapes that upstream stores as `@Variant(...)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Variant {
    /// `Stats/AllStats` holds the all-time transfer totals this way.
    IntegerHash(BTreeMap<String, i64>),
    /// `Network/Proxy/Port`.
    UShort(u16),
    /// Milliseconds since midnight, or -1 for a time that does not exist. The scheduler has two.
    Time(i32),
}

impl Variant {
    /// Reads `QDataStream` version `Qt_4_0`, the version `QSettings` uses.
    /// Returns `None` for any other shape.
    pub(crate) fn decode(bytes: &[u8]) -> Option<Self> {
        let mut input = Input(bytes);
        let variant = match input.u32()? {
            VARIANT_HASH => Self::IntegerHash(input.integer_hash()?),
            USHORT => Self::UShort(u16::from_be_bytes(input.take(2)?.try_into().ok()?)),
            TIME => Self::Time(i32::from_be_bytes(input.take(4)?.try_into().ok()?)),
            _ => return None,
        };
        input.0.is_empty().then_some(variant)
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        let tagged = |tag: u32, payload: &[u8]| [&tag.to_be_bytes(), payload].concat();
        match self {
            Self::IntegerHash(hash) => tagged(VARIANT_HASH, &encode_hash(hash)),
            Self::UShort(number) => tagged(USHORT, &number.to_be_bytes()),
            Self::Time(milliseconds) => tagged(TIME, &milliseconds.to_be_bytes()),
        }
    }
}

fn encode_hash(hash: &BTreeMap<String, i64>) -> Vec<u8> {
    let mut out = length(hash.len()).to_vec();
    for (key, value) in hash {
        let units: Vec<u8> = key.encode_utf16().flat_map(u16::to_be_bytes).collect();
        out.extend(length(units.len()));
        out.extend(units);
        out.extend(LONG_LONG.to_be_bytes());
        out.extend(value.to_be_bytes());
    }
    out
}

fn length(length: usize) -> [u8; 4] {
    u32::try_from(length).expect("a settings value is far below 4 GiB").to_be_bytes()
}

struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(count)?;
        self.0 = tail;
        Some(head)
    }

    fn integer_hash(&mut self) -> Option<BTreeMap<String, i64>> {
        let count = self.u32()?;
        let mut hash = BTreeMap::new();
        for _ in 0..count {
            let length = usize::try_from(self.u32()?).ok()?;
            let units: Vec<u16> = self
                .take(length)?
                .chunks(2)
                .map(|unit| Some(u16::from_be_bytes(unit.try_into().ok()?)))
                .collect::<Option<_>>()?;
            let key = String::from_utf16(&units).ok()?;
            hash.insert(key, self.integer()?);
        }
        Some(hash)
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
