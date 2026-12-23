//! Settings storage in the format that upstream's `QSettings` reads and writes.

mod ini;
mod value;
mod variant;

pub use ini::Settings;
pub use value::Value;
pub use variant::Variant;
