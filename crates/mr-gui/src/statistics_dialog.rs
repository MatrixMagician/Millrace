//! The statistics of the session. Ported from upstream's `statsdialog.cpp`.

use std::sync::Arc;

use gtk4::prelude::*;
use gtk4::{Align, Button, Label, Orientation, ScrolledWindow, Window};
use mr_config::SettingsStore;
use mr_core::SessionStatus;
use mr_net::friendly_unit;

use crate::add_dialog::framed;
use crate::columns::cut;
use crate::dialogs::{close, new_dialog};
use crate::option_pages::table;
use crate::saved_size::keep_size;
use crate::texts::{Phrase, fill, phrase, tr};

const REQUEST_LATENCY: Phrase = phrase("StatsDialog", "Request latency:", "");
const LATENCY: Phrase = phrase(
    "StatsDialog",
    "The time it takes from receiving a request from a peer until we're sending the response back on the socket",
    "",
);

/// Turns the status into the text of one line.
type Figure = fn(&SessionStatus) -> String;

/// libtorrent 2 does not count cache hits, so upstream hides them too.
const GROUPS: [(Phrase, &[(Phrase, Figure)]); 4] = [
    (
        phrase("StatsDialog", "User statistics", ""),
        &[
            (phrase("StatsDialog", "All-time upload:", ""), |status| size(status.all_time_upload)),
            (phrase("StatsDialog", "All-time download:", ""), |status| size(status.all_time_download)),
            (phrase("StatsDialog", "All-time share ratio:", ""), ratio),
            (phrase("StatsDialog", "Session waste:", ""), |status| size(status.total_wasted)),
            (phrase("StatsDialog", "Connected peers:", ""), |status| status.peers.to_string()),
        ],
    ),
    (
        phrase("StatsDialog", "Cache statistics", ""),
        &[(phrase("StatsDialog", "Total buffer size:", ""), |status| size(status.used_buffers * 16 * 1024))],
    ),
    (
        phrase("StatsDialog", "Performance statistics", ""),
        &[
            (phrase("StatsDialog", "Write cache overload:", ""), |status| {
                overload(status.disk_write_queue, status.peers)
            }),
            (phrase("StatsDialog", "Read cache overload:", ""), |status| {
                overload(status.disk_read_queue, status.peers)
            }),
            (phrase("StatsDialog", "Queued I/O jobs:", ""), |status| status.queued_jobs.to_string()),
            (phrase("StatsDialog", "Average time in queue:", ""), |status| microseconds(status.average_job_time)),
            (phrase("StatsDialog", "Total queued size:", ""), |status| size(status.queued_bytes)),
            (REQUEST_LATENCY, |status| microseconds(status.request_latency)),
        ],
    ),
    (
        phrase("StatsDialog", "Tracker statistics", ""),
        &[(phrase("StatsDialog", "Queued tracker announces:", ""), |status| {
            status.queued_tracker_announces.to_string()
        })],
    ),
];

fn microseconds(time: i64) -> String {
    fill(&tr("StatsDialog", "%1 μs"), &[&time.to_string()])
}

fn size(bytes: i64) -> String {
    friendly_unit(bytes.try_into().ok())
}

fn ratio(status: &SessionStatus) -> String {
    let (uploaded, downloaded) = (status.all_time_upload, status.all_time_download);
    if uploaded > 0 && downloaded > 0 { cut(uploaded as f64 / downloaded as f64, 2) } else { "-".to_owned() }
}

/// The share of the peers that wait for the disk.
fn overload(waiting: i64, peers: i64) -> String {
    let share = if waiting > 0 && peers > 0 { cut(100.0 * waiting as f64 / peers as f64, 2) } else { "0".to_owned() };
    format!("{share}%")
}

pub struct Statistics {
    pub window: Window,
    figures: Vec<(Label, Figure)>,
}

impl Statistics {
    pub fn new(parent: &Window, settings: &Arc<SettingsStore>) -> Self {
        let (window, content) = new_dialog(parent, &tr("StatsDialog", "Statistics"));
        window.set_modal(false);
        keep_size(&window, settings, "StatisticsDialog", (360, 480));
        let mut figures = Vec::new();
        let groups = gtk4::Box::new(Orientation::Vertical, 12);
        for (title, group) in GROUPS {
            let labels: Vec<_> = group.iter().map(|_| Label::builder().xalign(1.0).hexpand(true).build()).collect();
            let titles: Vec<_> = group.iter().map(|(title, _)| title.tr()).collect();
            let lines: Vec<(&str, &dyn AsRef<gtk4::Widget>)> =
                titles.iter().zip(&labels).map(|(title, label)| (&**title, label as _)).collect();
            groups.append(&framed(&title.tr(), &table(&lines)));
            for ((title, figure), label) in group.iter().zip(labels) {
                if *title == REQUEST_LATENCY {
                    label.set_tooltip_text(Some(&LATENCY.tr()));
                }
                figures.push((label, *figure));
            }
        }
        // The button stays in sight on a small screen.
        content.append(&ScrolledWindow::builder().child(&groups).vexpand(true).build());
        let close = Button::builder().label(close()).action_name("window.close").halign(Align::End).build();
        content.append(&close);
        Self { window, figures }
    }

    pub fn update(&self, status: &SessionStatus) {
        for (label, figure) in &self.figures {
            let text = figure(status);
            if label.text() != text {
                label.set_text(&text);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use mr_core::SessionStatus;

    use super::{overload, ratio};

    #[test]
    fn figures() {
        let of = |all_time_upload, all_time_download| {
            ratio(&SessionStatus { all_time_upload, all_time_download, ..SessionStatus::default() })
        };
        assert_eq!([of(0, 5), of(5, 0), of(2, 3)], ["-", "-", "0.66"]);
        assert_eq!([overload(0, 3), overload(1, 0), overload(1, 3)], ["0%", "0%", "33.33%"]);
    }
}
