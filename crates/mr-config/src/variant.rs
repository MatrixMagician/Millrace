use std::collections::BTreeMap;

const LONG_LONG: u32 = 4;
const VARIANT_HASH: u32 = 28;

/// The one `QVariant` shape upstream stores as `@Variant(...)`: a hash from names to integers.
/// `Stats/AllStats` holds the all-time transfer totals this way.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Variant {
    IntegerHash(BTreeMap<String, i64>),
}

impl Variant {
    /// Reads `QDataStream` version `Qt_4_0`, the version `QSettings` uses.
    /// Returns `None` for any other shape.
    pub(crate) fn decode(bytes: &[u8]) -> Option<Self> {
        let mut input = Input(bytes);
        if input.u32()? != VARIANT_HASH {
            return None;
        }
        let count = input.u32()?;
        let mut hash = BTreeMap::new();
        for _ in 0..count {
            let length = usize::try_from(input.u32()?).ok()?;
            let units: Vec<u16> = input
                .take(length)?
                .chunks(2)
                .map(|unit| Some(u16::from_be_bytes(unit.try_into().ok()?)))
                .collect::<Option<_>>()?;
            let key = String::from_utf16(&units).ok()?;
            if input.u32()? != LONG_LONG {
                return None;
            }
            hash.insert(key, i64::from_be_bytes(input.take(8)?.try_into().ok()?));
        }
        input.0.is_empty().then_some(Self::IntegerHash(hash))
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        let Self::IntegerHash(hash) = self;
        let mut out = VARIANT_HASH.to_be_bytes().to_vec();
        out.extend(length(hash.len()));
        for (key, value) in hash {
            let units: Vec<u8> = key.encode_utf16().flat_map(u16::to_be_bytes).collect();
            out.extend(length(units.len()));
            out.extend(units);
            out.extend(LONG_LONG.to_be_bytes());
            out.extend(value.to_be_bytes());
        }
        out
    }
}

fn length(length: usize) -> [u8; 4] {
    u32::try_from(length)
        .expect("a settings value is far below 4 GiB")
        .to_be_bytes()
}

struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(count)?;
        self.0 = tail;
        Some(head)
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }
}
