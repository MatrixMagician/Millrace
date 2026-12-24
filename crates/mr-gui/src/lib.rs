//! The GTK 4 application. Ported from upstream's `src/gui`.

mod columns;
mod compare;
pub mod icons;
mod sidebar;
mod sidebar_rows;
mod status_bar;
#[cfg(test)]
mod testing;
mod text_filter;
mod transfer_list;

pub use columns::Column;
pub use sidebar::Sidebar;
pub use status_bar::StatusBar;
pub use text_filter::{FILTER_COLUMNS, TextFilter};
pub use transfer_list::TransferList;
