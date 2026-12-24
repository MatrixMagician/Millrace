//! The GTK 4 application. Ported from upstream's `src/gui`.

mod add_dialog;
mod add_manager;
mod application;
mod batch_rename;
mod category_dialog;
mod column_layout;
mod columns;
mod compare;
mod context_menu;
mod dialogs;
mod favicons;
mod file_list;
mod file_tree;
pub mod icons;
mod main_window;
mod path_field;
mod preview;
mod saved_size;
mod share_limits;
mod sidebar;
mod sidebar_rows;
mod splash;
mod status_bar;
#[cfg(test)]
mod testing;
mod text_filter;
mod torrent_actions;
mod torrent_menu;
mod torrent_offer;
mod torrent_options;
mod transfer_list;

pub use add_dialog::AddDialog;
pub use add_manager::AddManager;
pub use application::{open, run, show_notice};
pub use columns::Column;
pub use favicons::Favicons;
pub use file_list::FileList;
pub use file_tree::{Check, Contents, Node, Priority};
pub use main_window::{Command, MainWindow};
pub use share_limits::ChosenLimits;
pub use sidebar::Sidebar;
pub use status_bar::StatusBar;
pub use text_filter::{FILTER_COLUMNS, PatternFormat, TextFilter};
pub use torrent_actions::Edit;
pub use torrent_options::TorrentOptions;
pub use transfer_list::TransferList;
