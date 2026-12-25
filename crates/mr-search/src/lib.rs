//! Searches for torrents with plugins in Python. Ported from upstream's `src/base/search`, and from
//! `src/webui/searchjobmanager.cpp` for the searches of the Web API.
//!
//! The plugins run in upstream's nova3, which is vendored unmodified. `SearchPlugins` looks after them
//! and `SearchJobs` runs searches.

mod capabilities;
mod environment;
mod jobs;
mod nova;
mod plugins;
mod process;
mod python;
mod result;
mod store;
mod tabs;
#[cfg(test)]
mod testing;
mod version;

pub use jobs::{SearchJob, SearchJobs};
pub use plugins::{PluginEvent, Query, SearchEnd, SearchPlugin, SearchPlugins, category_name};
pub use result::SearchResult;
pub use tabs::{SavedTab, SavedTabs, TabStore};
pub use version::Version;
