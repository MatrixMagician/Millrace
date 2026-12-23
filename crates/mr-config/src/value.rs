use crate::variant::Variant;

/// A setting as `QSettings` types it. Numbers and booleans are stored as strings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    /// `@Invalid()`, which `QSettings` also writes for an empty list.
    Invalid,
    String(String),
    /// Two or more items. A list with one item is stored as the item itself.
    List(Vec<Value>),
    /// `@ByteArray(...)`.
    Bytes(Vec<u8>),
    /// `@Variant(...)` holding a type that `Variant` decodes.
    Variant(Variant),
    /// Any other `@Type(...)` value, kept as written.
    Opaque(String),
}

impl Value {
    /// Decodes the text between the quotes, after INI unescaping.
    pub(crate) fn from_text(text: String) -> Self {
        let Some(tagged) = text.strip_prefix('@') else {
            return Self::String(text);
        };
        if tagged.starts_with('@') {
            return Self::String(tagged.to_owned());
        }
        if tagged == "Invalid()" {
            return Self::Invalid;
        }
        let Some((tag, payload)) = tagged
            .strip_suffix(')')
            .and_then(|rest| rest.split_once('('))
        else {
            return Self::String(text);
        };
        match tag {
            "ByteArray" => Self::Bytes(latin1(payload)),
            "String" => Self::String(payload.to_owned()),
            "Variant" => match Variant::decode(&latin1(payload)) {
                Some(variant) => Self::Variant(variant),
                None => Self::Opaque(text),
            },
            "DateTime" => Self::Opaque(text),
            // Qt splits at every space and closing bracket and checks only the count.
            "Rect" if payload.matches([' ', ')']).count() == 3 => Self::Opaque(text),
            "Size" | "Point" if payload.matches([' ', ')']).count() == 1 => Self::Opaque(text),
            _ => Self::String(text),
        }
    }

    /// The text to escape. `List` has no single text and is joined by the writer.
    pub(crate) fn to_text(&self) -> String {
        match self {
            Self::Invalid | Self::List(_) => "@Invalid()".to_owned(),
            Self::String(text) if text.contains('\0') => format!("@String({text})"),
            Self::String(text) if text.starts_with('@') => format!("@{text}"),
            Self::String(text) | Self::Opaque(text) => text.clone(),
            Self::Bytes(bytes) => tagged("ByteArray", bytes),
            Self::Variant(variant) => tagged("Variant", &variant.encode()),
        }
    }
}

fn tagged(tag: &str, bytes: &[u8]) -> String {
    let payload: String = bytes.iter().map(|&byte| char::from(byte)).collect();
    format!("@{tag}({payload})")
}

/// `QString::toLatin1`, which replaces what it cannot represent.
fn latin1(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| u8::try_from(c).unwrap_or(b'?'))
        .collect()
}
