//! The GTK 4 application. Ported from upstream's `src/gui`.

mod columns;
mod compare;
mod sidebar;
mod sidebar_rows;
#[cfg(test)]
mod testing;
mod transfer_list;

pub use columns::Column;
pub use sidebar::Sidebar;
pub use transfer_list::TransferList;
