//! The GTK 4 application. Ported from upstream's `src/gui`.

mod columns;
mod compare;
mod sidebar;
mod sidebar_rows;
mod status_bar;
#[cfg(test)]
mod testing;
mod transfer_list;

pub use columns::Column;
pub use sidebar::Sidebar;
pub use status_bar::StatusBar;
pub use transfer_list::TransferList;
