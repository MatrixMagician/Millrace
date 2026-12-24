//! The facts about a torrent. Ported from the general page of upstream's `propertieswidget.cpp`.

use std::sync::{Arc, LazyLock};

use gtk4::prelude::*;
use gtk4::{Frame, Grid, Label, Orientation, PolicyType, ScrolledWindow, glib, pango};
use mr_core::{MAX_ETA, TorrentState, TorrentView};
use mr_net::{friendly_duration, friendly_unit};
use pcre2::bytes::Regex;

use crate::columns::{INFINITY, NOT_AVAILABLE, cut, date, hash, limit, ratio, speed, total_leechers, total_seeds};
use crate::pieces_bar::{Kind, PiecesBar};
use crate::torrent_offer::is_finished;

type Fact = (&'static str, fn(&TorrentView) -> String);

const TRANSFER: [&[Fact]; 6] = [
    &[("Time Active:", time_active), ("ETA:", eta), ("Connections:", connections)],
    &[("Downloaded:", downloaded), ("Uploaded:", uploaded), ("Seeds:", seeds)],
    &[("Download Speed:", download_speed), ("Upload Speed:", upload_speed), ("Peers:", peers)],
    &[
        ("Download Limit:", |torrent| limit(torrent.download_limit)),
        ("Upload Limit:", |torrent| limit(torrent.upload_limit)),
        ("Wasted:", |torrent| size(torrent.status.total_failed_bytes + torrent.status.total_redundant_bytes)),
    ],
    &[
        ("Share Ratio:", |torrent| ratio(torrent.ratio())),
        ("Reannounce In:", |torrent| friendly_duration(torrent.status.next_announce_seconds)),
        ("Last Seen Complete:", last_seen_complete),
    ],
    &[("Popularity:", |torrent| ratio(torrent.popularity()))],
];

const INFORMATION: [&[Fact]; 7] = [
    &[("Total Size:", total_size), ("Pieces:", pieces), ("Created By:", |torrent| torrent.creator.clone())],
    &[
        ("Added On:", |torrent| date(torrent.status.added_time)),
        ("Completed On:", |torrent| date(torrent.status.completed_time)),
        ("Created On:", |torrent| date(torrent.creation_date)),
    ],
    &[("Private:", is_private)],
    &[("Info Hash v1:", |torrent| hash(torrent.hashes.has_v1, &torrent.hashes.v1))],
    &[("Info Hash v2:", |torrent| hash(torrent.hashes.has_v2, &torrent.hashes.v2))],
    &[("Save Path:", |torrent| torrent.save_path.to_string())],
    &[(COMMENT, |torrent| torrent.comment.clone())],
];
const COMMENT: &str = "Comment:";

pub struct GeneralTab {
    pub widget: ScrolledWindow,
    facts: Vec<(Fact, Label)>,
    bars: Grid,
    pub progress: PiecesBar,
    progress_text: Label,
    pub availability: PiecesBar,
    availability_text: Label,
    availability_label: Label,
}

impl GeneralTab {
    pub fn new() -> Self {
        let content = gtk4::Box::new(Orientation::Vertical, 6);
        let bars = Grid::builder().row_spacing(4).column_spacing(6).margin_start(6).margin_end(6).build();
        let (progress, availability) = (PiecesBar::new(Kind::Progress), PiecesBar::new(Kind::Availability));
        let [progress_text, availability_text] = [(); 2].map(|()| Label::builder().xalign(0.0).width_chars(6).build());
        let availability_label = Label::builder().label("Availability:").xalign(1.0).build();
        bars.attach(&Label::builder().label("Progress:").xalign(1.0).build(), 0, 0, 1, 1);
        bars.attach(&progress.widget, 1, 0, 1, 1);
        bars.attach(&progress_text, 2, 0, 1, 1);
        bars.attach(&availability_label, 0, 1, 1, 1);
        bars.attach(&availability.widget, 1, 1, 1, 1);
        bars.attach(&availability_text, 2, 1, 1, 1);
        content.append(&bars);
        let mut facts = Vec::new();
        content.append(&group("Transfer", &TRANSFER, &mut facts));
        content.append(&group("Information", &INFORMATION, &mut facts));
        let widget = ScrolledWindow::builder().child(&content).hscrollbar_policy(PolicyType::Automatic).build();
        let tab =
            Self { widget, facts, bars, progress, progress_text, availability, availability_text, availability_label };
        tab.show(None);
        tab
    }

    pub fn show(&self, torrent: Option<&Arc<TorrentView>>) {
        for ((title, text), label) in &self.facts {
            let text = torrent.map(|torrent| text(torrent)).unwrap_or_default();
            // A new text would end a selection of the user.
            if *title == COMMENT {
                let markup = with_links(&text);
                if label.label() != markup {
                    label.set_markup(&markup);
                }
            } else if label.text() != text {
                label.set_text(&text);
            }
        }
        self.progress.set_torrent(torrent.cloned());
        self.availability.set_torrent(torrent.cloned());
        let shown = torrent.filter(|torrent| torrent.metadata.is_some());
        let progress = shown.map(|torrent| format!("{}%", cut(torrent.progress * 100.0, 1)));
        self.progress_text.set_text(&progress.unwrap_or_default());
        let copies = shown.map(|torrent| cut(torrent.status.distributed_copies.into(), 3));
        self.availability_text.set_text(&copies.unwrap_or_default());
        let has_availability = torrent.is_some_and(|torrent| has_availability(torrent));
        self.availability_label.set_visible(has_availability);
        self.availability.widget.set_visible(has_availability);
        self.availability_text.set_visible(has_availability);
        self.bars.set_visible(torrent.is_some());
    }
}

/// Only a torrent that downloads knows which pieces its peers have.
pub fn has_availability(torrent: &TorrentView) -> bool {
    let is_waiting = matches!(
        torrent.state,
        TorrentState::QueuedDownloading
            | TorrentState::QueuedUploading
            | TorrentState::CheckingDownloading
            | TorrentState::CheckingUploading
            | TorrentState::CheckingResumeData
    );
    torrent.metadata.is_some() && !is_finished(torrent) && !torrent.is_stopped && !is_waiting
}

fn group(title: &str, rows: &[&[Fact]], labels: &mut Vec<(Fact, Label)>) -> Frame {
    let grid = Grid::builder().row_spacing(2).column_spacing(6);
    let grid = grid.margin_top(4).margin_bottom(4).margin_start(6).margin_end(6).build();
    for (row, facts) in (0..).zip(rows) {
        for (column, fact) in (0..).step_by(2).zip(*facts) {
            let is_popularity = fact.0 == "Popularity:";
            let hint = is_popularity.then_some("Ratio / Time Active (in months), indicates how popular the torrent is");
            let name = Label::builder().label(fact.0).xalign(1.0).valign(gtk4::Align::Start).build();
            name.set_tooltip_text(hint);
            grid.attach(&name, column, row, 1, 1);
            let value = Label::builder().xalign(0.0).hexpand(true).selectable(true).wrap(facts.len() == 1);
            let value = value.wrap_mode(pango::WrapMode::WordChar).build();
            value.set_tooltip_text(hint);
            grid.attach(&value, column + 1, row, if facts.len() == 1 { 5 } else { 1 }, 1);
            labels.push((*fact, value));
        }
    }
    Frame::builder().label(title).child(&grid).build()
}

fn size(bytes: i64) -> String {
    friendly_unit(bytes.try_into().ok())
}

fn time_active(torrent: &TorrentView) -> String {
    let status = &torrent.status;
    let active = friendly_duration(status.active_seconds);
    if is_finished(torrent) {
        format!("{active} (seeded for {})", friendly_duration(status.finished_seconds))
    } else {
        active
    }
}

fn eta(torrent: &TorrentView) -> String {
    if torrent.eta >= MAX_ETA { INFINITY.to_owned() } else { friendly_duration(torrent.eta) }
}

fn connections(torrent: &TorrentView) -> String {
    let status = &torrent.status;
    let max = if status.connections_limit < 0 { INFINITY.to_owned() } else { status.connections_limit.to_string() };
    format!("{} ({max} max)", status.num_connections)
}

fn downloaded(torrent: &TorrentView) -> String {
    let status = &torrent.status;
    format!("{} ({} this session)", size(status.all_time_download), size(status.total_payload_download))
}

fn uploaded(torrent: &TorrentView) -> String {
    let status = &torrent.status;
    format!("{} ({} this session)", size(status.all_time_upload), size(status.total_payload_upload))
}

fn seeds(torrent: &TorrentView) -> String {
    format!("{} ({} total)", torrent.status.num_seeds, total_seeds(torrent))
}

fn peers(torrent: &TorrentView) -> String {
    format!("{} ({} total)", torrent.status.num_peers - torrent.status.num_seeds, total_leechers(torrent))
}

fn with_average(rate: i32, bytes: i64, seconds: i64) -> String {
    // As in upstream, bytes without any time have no known average.
    let average = bytes / if seconds == 0 { -1 } else { seconds };
    let average = if average < 0 { size(average) } else { size(average) + "/s" };
    format!("{} ({average} avg.)", speed(rate))
}

fn download_speed(torrent: &TorrentView) -> String {
    let status = &torrent.status;
    let seconds = status.active_seconds - status.finished_seconds;
    with_average(status.download_payload_rate, status.all_time_download, seconds)
}

fn upload_speed(torrent: &TorrentView) -> String {
    let status = &torrent.status;
    with_average(status.upload_payload_rate, status.all_time_upload, status.active_seconds)
}

fn last_seen_complete(torrent: &TorrentView) -> String {
    let seconds = torrent.status.last_seen_complete_time;
    if seconds > 0 { date(seconds) } else { "Never".to_owned() }
}

fn total_size(torrent: &TorrentView) -> String {
    torrent.metadata.as_ref().map(|metadata| size(metadata.total_size)).unwrap_or_default()
}

fn pieces(torrent: &TorrentView) -> String {
    let Some(metadata) = &torrent.metadata else { return String::new() };
    let length = size(metadata.piece_length.into());
    format!("{} x {length} (have {})", metadata.num_pieces, torrent.status.num_pieces)
}

fn is_private(torrent: &TorrentView) -> String {
    match &torrent.metadata {
        Some(metadata) if metadata.is_private => "Yes".to_owned(),
        Some(_) => "No".to_owned(),
        None => NOT_AVAILABLE.to_owned(),
    }
}

/// Markup where web addresses are links, with or without a scheme. Ported from `Utils::Misc::parseHtmlLinks`.
fn with_links(text: &str) -> String {
    static LINK: LazyLock<Regex> = LazyLock::new(|| {
        let with_scheme = r"https?://([a-zA-Z0-9_-]+\.)+[a-zA-Z0-9?%=&/_.:#;-]+";
        let endings = "aero|arpa|asia|biz|cat|com|coop|edu|gov|info|int|jobs|mil|mobi|museum|name|net|org|pro|ro|ru|\
            tel|travel";
        let without =
            format!(r"([a-zA-Z0-9_-]+\.)+(?={}|{endings})[a-zA-Z0-9?%=&/_.:#;-]+", endings.to_ascii_uppercase());
        Regex::new(&format!(r"(?<!\S)({with_scheme}|{without})")).expect("a constant pattern")
    });
    let text = glib::markup_escape_text(text);
    let mut markup = String::new();
    let mut end = 0;
    for link in LINK.find_iter(text.as_bytes()).filter_map(Result::ok) {
        let address = &text[link.start()..link.end()];
        let scheme = if address.starts_with("http") { "" } else { "http://" };
        markup += &text[end..link.start()];
        markup += &format!("<a href=\"{scheme}{address}\">{address}</a>");
        end = link.end();
    }
    markup + &text[end..]
}

#[cfg(test)]
mod tests {
    use mr_core::{TorrentState, TorrentView};
    use mr_engine::TorrentStatus;

    use super::{INFORMATION, TRANSFER, has_availability, with_links};
    use crate::testing::torrent;

    fn fact(title: &str, torrent: &TorrentView) -> String {
        let mut facts = TRANSFER.iter().chain(&INFORMATION).copied().flatten();
        let (_, text) = facts.find(|(name, _)| *name == title).unwrap();
        text(torrent).replace('\u{a0}', " ")
    }

    #[test]
    fn facts_as_upstream_writes_them() {
        let idle = torrent();
        for (title, text) in [
            ("Download Speed:", "0 B/s (0 B/s avg.)"),
            ("Last Seen Complete:", "Never"),
            ("Private:", "N/A"),
            ("Pieces:", ""),
            ("Info Hash v2:", "N/A"),
            ("Download Limit:", "∞"),
        ] {
            assert_eq!(fact(title, &idle), text, "{title}");
        }
        let status = TorrentStatus {
            active_seconds: 100,
            all_time_download: 204_800,
            all_time_upload: 1024,
            total_payload_download: 1024,
            download_payload_rate: 2048,
            num_connections: 3,
            connections_limit: -1,
            num_peers: 5,
            num_seeds: 2,
            num_complete: 10,
            num_incomplete: 20,
            ..TorrentStatus::default()
        };
        let busy = TorrentView { status, upload_limit: 1024, ..torrent() };
        for (title, text) in [
            ("Downloaded:", "200.0 KiB (1.0 KiB this session)"),
            ("Download Speed:", "2.0 KiB/s (2.0 KiB/s avg.)"),
            ("Upload Speed:", "0 B/s (10 B/s avg.)"),
            ("Connections:", "3 (∞ max)"),
            ("Seeds:", "2 (10 total)"),
            ("Peers:", "3 (20 total)"),
            ("Upload Limit:", "1.0 KiB/s"),
            ("Time Active:", "1m"),
        ] {
            assert_eq!(fact(title, &busy), text, "{title}");
        }
        let status = TorrentStatus { all_time_download: 5, ..TorrentStatus::default() };
        assert_eq!(fact("Download Speed:", &TorrentView { status, ..torrent() }), "0 B/s (Unknown avg.)");
    }

    #[test]
    fn availability_needs_metadata() {
        assert!(!has_availability(&TorrentView { state: TorrentState::Downloading, ..torrent() }));
    }

    #[test]
    fn addresses_become_links() {
        let link = |address: &str, text: &str| format!("<a href=\"{address}\">{text}</a>");
        let cases = [
            ("plain <b>", "plain &lt;b&gt;".to_owned()),
            (
                "see https://a.example/x?y=1",
                format!("see {}", link("https://a.example/x?y=1", "https://a.example/x?y=1")),
            ),
            ("www.example.com\nnext", format!("{}\nnext", link("http://www.example.com", "www.example.com"))),
            ("http://a.b/?x&y", link("http://a.b/?x&amp;y", "http://a.b/?x&amp;y")),
            ("(http://a.b/)", "(http://a.b/)".to_owned()),
            ("file.txt", "file.txt".to_owned()),
        ];
        for (text, markup) in cases {
            assert_eq!(with_links(text), markup);
        }
    }
}
