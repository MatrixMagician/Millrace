//! The GTK 4 application. Ported from upstream's `src/gui`.

mod columns;
mod compare;
#[cfg(test)]
mod testing;
mod transfer_list;

pub use columns::Column;
pub use transfer_list::TransferList;
