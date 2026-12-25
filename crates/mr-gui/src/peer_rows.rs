//! What the list of peers shows. Ported from upstream's `peerlistwidget.cpp` and `peerlistsortmodel.cpp`.

use std::borrow::Cow;
use std::cmp::Ordering;

use mr_core::PeerView;
use mr_net::{country_name, friendly_unit};

use crate::columns::{cut, not_available, speed};
use crate::compare::{ignoring_case, natural};
use crate::icons;
use crate::row_table::Row;
use crate::texts::{tr, tr_as};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    Country,
    Address,
    Port,
    Connection,
    Flags,
    Client,
    PeerIdClient,
    Progress,
    DownSpeed,
    UpSpeed,
    Downloaded,
    Uploaded,
    Relevance,
    Files,
    Contribution,
}

/// A peer, with what the network told about its address.
#[derive(Clone, Debug, PartialEq)]
pub struct Peer {
    pub view: PeerView,
    /// The ISO 3166-1 code. Empty if it is not known.
    pub country: String,
    /// Empty if it is not known.
    pub host_name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PeerRow {
    pub peer: Peer,
    pub hides_zeros: bool,
}

impl PeerRow {
    fn country(&self) -> &str {
        if self.peer.country.is_empty() { "" } else { country_name(&self.peer.country) }
    }

    fn address(&self) -> &str {
        if self.peer.host_name.is_empty() { &self.peer.view.address } else { &self.peer.host_name }
    }
}

impl Row for PeerRow {
    type Column = Column;
    const COLUMNS: &'static [Column] = &[
        Column::Country,
        Column::Address,
        Column::Port,
        Column::Connection,
        Column::Flags,
        Column::Client,
        Column::PeerIdClient,
        Column::Progress,
        Column::DownSpeed,
        Column::UpSpeed,
        Column::Downloaded,
        Column::Uploaded,
        Column::Relevance,
        Column::Files,
        Column::Contribution,
    ];

    fn title(column: Column) -> Cow<'static, str> {
        match column {
            Column::Country => tr("PeerListWidget", "Country/Region"),
            Column::Address => tr("PeerListWidget", "IP/Address"),
            Column::Port => tr("PeerListWidget", "Port"),
            Column::Connection => tr("PeerListWidget", "Connection"),
            Column::Flags => tr("PeerListWidget", "Flags"),
            Column::Client => tr_as("PeerListWidget", "Client", "i.e.: Client application"),
            Column::PeerIdClient => tr_as("PeerListWidget", "Peer ID Client", "i.e.: Client resolved from Peer ID"),
            Column::Progress => tr_as("PeerListWidget", "Progress", "i.e: % downloaded"),
            Column::DownSpeed => tr_as("PeerListWidget", "Down Speed", "i.e: Download speed"),
            Column::UpSpeed => tr_as("PeerListWidget", "Up Speed", "i.e: Upload speed"),
            Column::Downloaded => tr_as("PeerListWidget", "Downloaded", "i.e: total data downloaded"),
            Column::Uploaded => tr_as("PeerListWidget", "Uploaded", "i.e: total data uploaded"),
            Column::Relevance => tr_as(
                "PeerListWidget",
                "Relevance",
                "i.e: How relevant this peer is to us. How many pieces it has that we don't.",
            ),
            Column::Contribution => tr_as(
                "PeerListWidget",
                "Contribution",
                "i.e: How much of this peer's current progress was provided by us",
            ),
            Column::Files => tr_as("PeerListWidget", "Files", "i.e. files that are being downloaded right now"),
        }
    }

    fn is_number(column: Column) -> bool {
        !matches!(
            column,
            Column::Country
                | Column::Address
                | Column::Connection
                | Column::Flags
                | Column::Client
                | Column::PeerIdClient
                | Column::Files
        )
    }

    fn is_shown_at_first(column: Column) -> bool {
        column != Column::PeerIdClient
    }

    fn has_icons(column: Column) -> bool {
        column == Column::Country
    }

    fn key(&self) -> String {
        format!("{} {}", self.peer.view.endpoint(), self.peer.view.connection)
    }

    fn text(&self, column: Column, _is_open: bool) -> String {
        let peer = &self.peer.view;
        let unless_hidden =
            |value: i64, text: String| if self.hides_zeros && value <= 0 { String::new() } else { text };
        let size = |bytes: i64| unless_hidden(bytes, friendly_unit(bytes.try_into().ok()));
        let rate = |rate: i32| unless_hidden(rate.into(), speed(rate));
        let percent = |value: f64| format!("{}%", cut(value * 100.0, 1));
        match column {
            Column::Country => String::new(),
            Column::Address => self.address().to_owned(),
            Column::Port if peer.is_i2p => not_available(),
            Column::Port => peer.port.to_string(),
            Column::Connection => peer.connection.to_owned(),
            Column::Flags => peer.flags.clone(),
            Column::Client => peer.client.clone(),
            Column::PeerIdClient => peer.peer_id_client.clone(),
            Column::Progress => percent(peer.progress),
            Column::DownSpeed => rate(peer.down_speed),
            Column::UpSpeed => rate(peer.up_speed),
            Column::Downloaded => size(peer.downloaded),
            Column::Uploaded => size(peer.uploaded),
            Column::Relevance => percent(peer.relevance),
            Column::Contribution => percent(peer.contribution),
            Column::Files => peer.files.join(";"),
        }
    }

    fn tooltip(&self, column: Column) -> String {
        let peer = &self.peer.view;
        match column {
            Column::Country => self.country().to_owned(),
            Column::Address => peer.address.clone(),
            Column::Flags => peer.flags_description.clone(),
            Column::Client => peer.client.clone(),
            Column::Files => peer.files.join("\n"),
            _ => String::new(),
        }
    }

    fn icon(&self, column: Column) -> Option<String> {
        let country = Some(&self.peer.country).filter(|country| column == Column::Country && !country.is_empty())?;
        Some(icons::name(&format!("flag-{}", country.to_lowercase())))
    }

    fn compare(&self, other: &Self, column: Column) -> Ordering {
        let (left, right) = (&self.peer.view, &other.peer.view);
        let is_plain = |row: &Self| row.peer.host_name.is_empty() && row.peer.view.ip.is_some();
        match column {
            Column::Country => ignoring_case(self.country(), other.country()),
            Column::Address if is_plain(self) && is_plain(other) => {
                left.ip.cmp(&right.ip).then(left.port.cmp(&right.port))
            }
            Column::Address => natural(self.address(), other.address()),
            Column::Client => natural(&left.client, &right.client),
            Column::Connection | Column::Flags | Column::PeerIdClient | Column::Files => {
                ignoring_case(&self.text(column, false), &other.text(column, false))
            }
            Column::Port => left.port.cmp(&right.port),
            Column::Progress => left.progress.total_cmp(&right.progress),
            Column::DownSpeed => left.down_speed.cmp(&right.down_speed),
            Column::UpSpeed => left.up_speed.cmp(&right.up_speed),
            Column::Downloaded => left.downloaded.cmp(&right.downloaded),
            Column::Uploaded => left.uploaded.cmp(&right.uploaded),
            Column::Relevance => left.relevance.total_cmp(&right.relevance),
            Column::Contribution => left.contribution.total_cmp(&right.contribution),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering::{Greater, Less};

    use mr_core::PeerView;

    use super::{Column, Peer, PeerRow};
    use crate::row_table::Row;

    fn row(address: &str, host_name: &str) -> PeerRow {
        let view = PeerView {
            address: address.to_owned(),
            is_i2p: false,
            ip: address.parse().ok(),
            port: 6881,
            client: "Client".to_owned(),
            peer_id_client: "-qB5310-".to_owned(),
            connection: "BT",
            flags: "D".to_owned(),
            flags_description: "D = x".to_owned(),
            progress: 1.0,
            down_speed: 2048,
            up_speed: 0,
            downloaded: 0,
            uploaded: 1024,
            relevance: 0.0,
            contribution: 0.3339,
            files: vec!["t/a".to_owned(), "t/b".to_owned()],
        };
        PeerRow { peer: Peer { view, country: "DE".to_owned(), host_name: host_name.to_owned() }, hides_zeros: false }
    }

    #[test]
    fn a_peer_looks_as_in_upstream() {
        let mut row = row("10.0.0.2", "");
        let texts = |row: &PeerRow| {
            PeerRow::COLUMNS.iter().map(|column| row.text(*column, false).replace('\u{a0}', " ")).collect::<Vec<_>>()
        };
        let start = ["", "10.0.0.2", "6881", "BT", "D", "Client", "-qB5310-", "100.0%"];
        assert_eq!(texts(&row)[..8], start);
        assert_eq!(texts(&row)[8..], ["2.0 KiB/s", "0 B/s", "0 B", "1.0 KiB", "0.0%", "t/a;t/b", "33.3%"]);
        assert_eq!((row.tooltip(Column::Country), row.tooltip(Column::Files)), ("Germany".into(), "t/a\nt/b".into()));
        assert_eq!(row.icon(Column::Country).as_deref(), Some("mr-flag-de"));
        row.hides_zeros = true;
        assert_eq!(texts(&row)[8..12], ["2.0 KiB/s", "", "", "1.0 KiB"]);
        row.peer.country.clear();
        assert_eq!((row.icon(Column::Country), row.tooltip(Column::Country)), (None, String::new()));
    }

    #[test]
    fn addresses_sort_by_value_and_host_names_as_text() {
        let compare = |left: &PeerRow, right: &PeerRow| left.compare(right, Column::Address);
        assert_eq!(compare(&row("10.0.0.2", ""), &row("9.0.0.1", "")), Greater);
        assert_eq!(compare(&row("200.0.0.1", ""), &row("::1", "")), Less);
        assert_eq!(compare(&row("10.0.0.2", "b9.example"), &row("9.0.0.1", "b10.example")), Less);
        let named = row("10.0.0.2", "a.example");
        assert_eq!(
            (named.text(Column::Address, false), named.tooltip(Column::Address)),
            ("a.example".into(), "10.0.0.2".into())
        );
    }
}
