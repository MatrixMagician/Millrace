//! RSS feeds and the rules that download from them. Ported from upstream's `src/base/rss`.

mod article;
mod date;
mod entities;
mod parser;
#[cfg(test)]
mod tests;
mod xml;
