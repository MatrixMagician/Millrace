//! The advanced options. Ported from upstream's `advancedsettings.cpp`, with the rows that count on Linux.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{Align, DropDown, Grid, Label, StringList, Widget};
use mr_engine::has_setting;
use mr_webapi::interfaces;

use crate::number_field::name_least;
use crate::option_fields::{Fields, Numbers, Place};
use crate::option_pages::with_unit;
use crate::path_field::PathField;

use Place::{Flag, Number, Shared};

const LIBTORRENT: &str = "https://www.libtorrent.org/reference-Settings.html";
const BDECODING: &str = "https://www.libtorrent.org/reference-Bdecoding.html#bdecode()";
const DISABLED: Option<&str> = Some("0 (disabled)");
const ANY: Numbers = Numbers::new(0, i32::MAX);
const POSITIVE: Numbers = Numbers::new(1, i32::MAX);
const PORTS: Numbers = Numbers::new(0, 65_535);
const KIBIBYTES: Numbers = Numbers::new(0, i32::MAX / 1024).times(1024);

pub struct AdvancedPage {
    pub widget: Grid,
    /// The switch of the speed graphs, which other parts of the window refer to.
    pub speed_graphs: gtk4::CheckButton,
}

struct Rows<'a> {
    fields: &'a Fields,
    grid: Grid,
    count: i32,
}

/// Where the documentation of libtorrent describes a setting. Empty for a setting that is not in it.
type Section = &'static str;

impl Rows<'_> {
    fn header(&mut self, title: &str, documentation: &str) {
        let title = Label::builder().label(title).css_classes(["heading"]).build();
        let link = format!("<a href=\"{documentation}\">Open documentation</a>");
        self.attach(&title, Label::builder().label(link).use_markup(true).xalign(0.0).build().upcast_ref());
    }

    fn attach(&mut self, title: &Label, field: &Widget) {
        title.set_margin_end(12);
        title.set_tooltip_text(field.tooltip_text().as_deref());
        field.set_halign(Align::Start);
        self.grid.attach(title, 0, self.count, 1, 1);
        self.grid.attach(field, 1, self.count, 1, 1);
        self.count += 1;
    }

    fn row(&mut self, title: &str, section: Section, field: &impl IsA<Widget>) {
        let label = Label::builder().xalign(0.0).wrap(true).build();
        let title = gtk4::glib::markup_escape_text(title);
        let link = match section {
            "" => String::new(),
            section if section.starts_with("http") => format!(" <a href=\"{section}\">(?)</a>"),
            section => format!(" <a href=\"{LIBTORRENT}#{section}\">(?)</a>"),
        };
        label.set_markup(&format!("{title}{link}"));
        self.attach(&label, field.upcast_ref());
    }

    fn flag(&mut self, title: &str, section: Section, place: Place) -> gtk4::CheckButton {
        let field = self.fields.check(place, "");
        self.row(title, section, &field);
        field
    }

    fn number(
        &mut self,
        title: &str,
        section: Section,
        name: &'static str,
        numbers: Numbers,
        unit: &str,
        name_of_least: Option<&'static str>,
    ) {
        let field = self.fields.number(Shared(name), numbers);
        name_of_least.inspect(|name| name_least(&field, name));
        self.row(title, section, &with_unit(&field, unit));
    }

    fn choice<T: Clone + Into<serde_json::Value>>(
        &mut self,
        title: &str,
        section: Section,
        name: &'static str,
        choices: &[(&str, T)],
    ) {
        let field = self.fields.choice(Shared(name), choices);
        self.row(title, section, &field);
    }

    fn text(&mut self, title: &str, section: Section, name: &'static str) -> gtk4::Entry {
        let field = self.fields.text(Shared(name));
        field.set_width_chars(36);
        self.row(title, section, &field);
        field
    }
}

pub fn advanced(fields: &Fields) -> AdvancedPage {
    let grid = Grid::builder().row_spacing(4).column_spacing(6).build();
    let mut rows = Rows { fields, grid, count: 0 };
    let speed_graphs = program(&mut rows);
    session(&mut rows);
    AdvancedPage { widget: rows.grid, speed_graphs }
}

fn program(rows: &mut Rows) -> gtk4::CheckButton {
    let wiki = "https://github.com/qbittorrent/qBittorrent/wiki/Explanation-of-Options-in-qBittorrent#Advanced";
    rows.header("Millrace Section", wiki);
    let storages = [("Fastresume files", "Legacy"), ("SQLite database (experimental)", "SQLite")];
    rows.choice("Resume data storage type (requires restart)", "", "resume_data_storage_type", &storages);
    let removals = [("Delete files permanently", "Delete"), ("Move files to trash (if possible)", "MoveToTrash")];
    rows.choice("Torrent content removing mode", "", "torrent_content_remove_option", &removals);
    network(rows);
    rows.number("Save resume data interval [0: disabled]", "", "save_resume_data_interval", ANY, "min", DISABLED);
    rows.number("Save statistics interval [0: disabled]", "", "save_statistics_interval", ANY, "min", DISABLED);
    let mebibytes = Numbers::new(1, i32::MAX / 1024 / 1024).times(1024 * 1024);
    rows.number(".torrent file size limit", "", "torrent_file_size_limit", mebibytes, "MiB", None);
    rows.flag("Confirm torrent recheck", "", Shared("confirm_torrent_recheck"));
    rows.flag("Recheck torrents on completion", "", Shared("recheck_completed_torrents"));
    let name = rows.text("Customize application instance name", "", "app_instance_name");
    name.set_tooltip_text(Some("It appends the text to the window title to help distinguish Millrace instances"));
    let interval = Numbers::new(30, 99_999);
    rows.number("Refresh interval", "", "refresh_interval", interval, "ms", None);
    rows.flag("Resolve peer host names", "", Shared("resolve_peer_host_names"));
    rows.flag("Resolve peer countries", "", Shared("resolve_peer_countries"));
    rows.flag("Display notifications", "", Flag("GUI/Notifications/Enabled", true));
    rows.flag("Display notifications for added torrents", "", Flag("GUI/Notifications/TorrentAdded", false));
    let timeout = rows.fields.number(Number("GUI/Notifications/Timeout", -1), Numbers::new(-1, i32::MAX));
    let title = "Notification timeout [0: infinite, -1: system default]";
    rows.row(title, "", &with_unit(&timeout, "ms"));
    rows.flag("Confirm removal of all tags", "", Shared("confirm_remove_all_tags"));
    let title = "Confirm removal of tracker from all torrents";
    rows.flag(title, "", Shared("confirm_remove_tracker_from_all_torrents"));
    let title = "Reannounce to all trackers when IP or port changed";
    rows.flag(title, "", Shared("reannounce_when_address_changed"));
    rows.flag("Download tracker's favicon", "", Flag("GUI/DownloadTrackerFavicon", false));
    let history = rows.fields.number(Number("AddNewTorrentDialog/SavePathHistoryLength", 8), Numbers::new(0, 99));
    rows.row("Save path history length", "", &history);
    let speed_graphs = rows.flag("Enable speed graphs", "", Flag("SpeedWidget/Enabled", true));
    rows.flag("Enable icons in menus", "", Flag("Preferences/Advanced/EnableIconsInMenus", true));
    let title = "Attach \"Add new torrent\" dialog to main window";
    rows.flag(title, "", Flag("AddNewTorrentDialog/Attached", false));
    rows.flag("Enable embedded tracker", "", Shared("enable_embedded_tracker"));
    rows.number("Embedded tracker port", "", "embedded_tracker_port", Numbers::new(1, 65_535), "", None);
    let title = "Enable port forwarding for embedded tracker";
    rows.flag(title, "", Shared("embedded_tracker_port_forwarding"));
    let ignores = rows.fields.check(Shared("ignore_ssl_errors"), "");
    ignores.set_tooltip_text(Some(
        "Affects certificate validation and non-torrent protocol activities (e.g. RSS feeds, program updates, \
        torrent files, geoip db, etc)",
    ));
    rows.row("Ignore SSL errors", "", &ignores);
    let python = PathField::for_file("Select Python Executable", &[]);
    python.entry.set_placeholder_text(Some("(Auto detect if empty)"));
    python.entry.set_width_chars(32);
    let python = rows.fields.path(Shared("python_executable_path"), python);
    rows.row("Python executable path (may require restart)", "", &python.widget);
    rows.flag("Start BitTorrent session in paused state", "", Shared("start_paused"));
    let title = "BitTorrent session shutdown timeout [-1: unlimited]";
    let seconds = Numbers::new(-1, i32::MAX);
    rows.number(title, "", "shutdown_timeout", seconds, "sec", Some("-1 (unlimited)"));
    speed_graphs
}

/// The addresses to choose from belong to the interface that is selected.
fn network(rows: &mut Rows) {
    const INTERFACE: Place = Shared("current_network_interface");
    const ADDRESS: Place = Shared("current_interface_address");
    let known = Rc::new(interfaces());
    let mut offered = vec![("Any interface", "")];
    offered.extend(known.iter().map(|(name, _)| (name.as_str(), name.as_str())));
    let saved = rows.fields.string(INTERFACE);
    let title = rows.fields.string(Shared("current_interface_name"));
    if !offered.iter().any(|(_, name)| *name == saved) {
        offered.push((&title, &saved));
    }
    let interface = rows.fields.choice(INTERFACE, &offered);
    let names: Vec<String> = offered.iter().map(|(_, name)| (*name).to_owned()).collect();
    rows.row("Network interface", "", &interface);

    let saved = rows.fields.string(ADDRESS);
    let addresses: Rc<RefCell<Vec<String>>> = Rc::default();
    let choice = DropDown::builder().build();
    let (offered, shown) = (Rc::clone(&addresses), choice.clone());
    let offer = move |interface: &DropDown| {
        let name = names.get(interface.selected() as usize).map_or("", String::as_str);
        let list = addresses_of(&known, name, &saved);
        let titles: Vec<_> = list.iter().map(|(title, _)| title.as_str()).collect();
        let position = list.iter().position(|(_, address)| *address == saved);
        let model = StringList::new(&titles);
        // Changing the model selects something, and whoever listens then reads the new list.
        offered.replace(list.into_iter().map(|(_, address)| address).collect());
        shown.set_model(Some(&model));
        shown.set_selected(position.and_then(|index| u32::try_from(index).ok()).unwrap_or(0));
    };
    offer(&interface);
    interface.connect_selected_notify(offer);
    let (changed, read) = (rows.fields.changed(), choice.clone());
    choice.connect_selected_notify(move |_| changed());
    rows.fields.add(move || {
        let address = addresses.borrow().get(read.selected() as usize).cloned().unwrap_or_default();
        vec![(ADDRESS, address.into())]
    });
    rows.row("Optional IP address to bind to", "", &choice);
}

/// Titles with the addresses that they stand for. The saved one is always among them.
fn addresses_of(known: &[(String, Vec<String>)], interface: &str, saved: &str) -> Vec<(String, String)> {
    let general = [("All addresses", ""), ("All IPv4 addresses", "0.0.0.0"), ("All IPv6 addresses", "::")];
    let mut offered: Vec<_> =
        general.iter().map(|(title, address)| ((*title).to_owned(), (*address).to_owned())).collect();
    let own = known.iter().filter(|(name, _)| interface.is_empty() || name == interface);
    offered.extend(own.flat_map(|(_, addresses)| addresses).map(|address| (address.clone(), address.clone())));
    if !offered.iter().any(|(_, address)| address == saved) {
        offered.push((saved.to_owned(), saved.to_owned()));
    }
    offered
}

fn session(rows: &mut Rows) {
    let is_2_1 = has_setting("webtorrent_stun_server");
    rows.header("libtorrent Section", LIBTORRENT);
    rows.number("Bdecode depth limit", BDECODING, "bdecode_depth_limit", ANY, "", None);
    rows.number("Bdecode token limit", BDECODING, "bdecode_token_limit", ANY, "", None);
    let threads = Numbers::new(1, 1024);
    rows.number("Asynchronous I/O threads", "aio_threads", "async_io_threads", threads, "", None);
    rows.number("Hashing threads", "hashing_threads", "hashing_threads", threads, "", None);
    rows.number("File pool size", "file_pool_size", "file_pool_size", POSITIVE, "", None);
    let title = "Outstanding memory when checking torrents";
    rows.number(title, "checking_mem_usage", "checking_memory_use", threads, "MiB", None);
    let queue = Numbers::new(1, i32::MAX / 1024).times(1024);
    rows.number("Disk queue size", "max_queued_disk_bytes", "disk_queue_size", queue, "KiB", None);
    let kinds = [
        ("Default", 0),
        ("Memory mapped files", 1),
        ("POSIX-compliant", 2),
        ("Simple pread/pwrite", 3),
        ("Pread/pwrite", 4),
    ];
    let kinds = if is_2_1 { &kinds[..] } else { &kinds[..4] };
    let section = "https://www.libtorrent.org/single-page-ref.html#default-disk-io-constructor";
    rows.choice("Disk IO type (requires restart)", section, "disk_io_type", kinds);
    let modes = [("Disable OS cache", 0), ("Enable OS cache", 1), ("Write-through", 2)];
    rows.choice("Disk IO read mode", "disk_io_read_mode", "disk_io_read_mode", &modes[..2]);
    rows.choice("Disk IO write mode", "disk_io_write_mode", "disk_io_write_mode", &modes);
    let section = "https://www.libtorrent.org/single-page-ref.html#piece_extent_affinity";
    rows.flag("Use piece extent affinity", section, Shared("enable_piece_extent_affinity"));
    rows.flag("Send upload piece suggestions", "suggest_mode", Shared("enable_upload_suggestions"));
    let title = "Send buffer watermark";
    rows.number(title, "send_buffer_watermark", "send_buffer_watermark", POSITIVE, "KiB", None);
    let title = "Send buffer low watermark";
    rows.number(title, "send_buffer_low_watermark", "send_buffer_low_watermark", POSITIVE, "KiB", None);
    let title = "Send buffer watermark factor";
    rows.number(title, "send_buffer_watermark_factor", "send_buffer_watermark_factor", POSITIVE, "%", None);
    connections(rows);
    announces(rows);
    let percent = Numbers::new(0, 100);
    rows.number("Peer turnover disconnect percentage", "peer_turnover", "peer_turnover", percent, "%", None);
    let title = "Peer turnover threshold percentage";
    rows.number(title, "peer_turnover", "peer_turnover_cutoff", percent, "%", None);
    let title = "Peer turnover disconnect interval";
    rows.number(title, "peer_turnover", "peer_turnover_interval", Numbers::new(30, 3600), "s", None);
    let title = "Maximum outstanding requests to a single peer";
    rows.number(title, "max_out_request_queue", "request_queue_size", POSITIVE, "", None);
    let title = "Maximum outstanding block requests from a peer";
    rows.number(title, "max_allowed_in_request_queue", "max_outstanding_block_requests", POSITIVE, "", None);
    let nodes = rows.text("DHT bootstrap nodes", "dht_bootstrap_nodes", "dht_bootstrap_nodes");
    nodes.set_placeholder_text(Some("Resets to default if empty"));
    if is_2_1 {
        let title = "STUN server for WebTorrent NAT traversal";
        rows.text(title, "webtorrent_stun_server", "webtorrent_stun_server");
    }
    let (quantity, length, variance) = (Numbers::new(1, 16), Numbers::new(0, 7), Numbers::new(-7, 7));
    for (title, name, numbers) in [
        ("I2P inbound quantity", "i2p_inbound_quantity", quantity),
        ("I2P outbound quantity", "i2p_outbound_quantity", quantity),
        ("I2P inbound length", "i2p_inbound_length", length),
        ("I2P outbound length", "i2p_outbound_length", length),
        ("I2P inbound length variance", "i2p_inbound_length_variance", variance),
        ("I2P outbound length variance", "i2p_outbound_length_variance", variance),
    ] {
        if has_setting(name) {
            rows.number(title, name, name, numbers, "", None);
        }
    }
}

fn connections(rows: &mut Rows) {
    rows.number("Outgoing connections per second", "connection_speed", "connection_speed", ANY, "", None);
    let title = "Allow outgoing connections when seeding";
    rows.flag(title, "seeding_outgoing_connections", Shared("seeding_outgoing_connections"));
    let system = Some("0 (system default)");
    let title = "Socket send buffer size [0: system default]";
    rows.number(title, "send_socket_buffer_size", "socket_send_buffer_size", KIBIBYTES, "KiB", system);
    let title = "Socket receive buffer size [0: system default]";
    rows.number(title, "recv_socket_buffer_size", "socket_receive_buffer_size", KIBIBYTES, "KiB", system);
    rows.number("Socket backlog size", "listen_queue_size", "socket_backlog_size", POSITIVE, "", None);
    let title = "Outgoing ports (Min) [0: disabled]";
    rows.number(title, "outgoing_port", "outgoing_ports_min", PORTS, "", DISABLED);
    let title = "Outgoing ports (Max) [0: disabled]";
    rows.number(title, "outgoing_port", "outgoing_ports_max", PORTS, "", DISABLED);
    let (title, name) = ("UPnP lease duration [0: permanent lease]", "upnp_lease_duration");
    rows.number(title, name, name, ANY, "s", Some("0 (permanent lease)"));
    let title = "Differentiated Services Code Point (DSCP) for connections to peers";
    rows.number(title, "peer_dscp", "peer_tos", Numbers::new(0, 255), "", None);
    let modes = [("Prefer TCP", 0), ("Peer proportional (throttles TCP)", 1)];
    rows.choice("μTP-TCP mixed mode algorithm", "mixed_mode_algorithm", "utp_tcp_mixed_mode", &modes);
    let title = "Internal hostname resolver cache expiry interval";
    rows.number(title, "resolver_cache_timeout", "hostname_cache_ttl", ANY, "s", None);
    for (title, section, name) in [
        ("Support internationalized domain name (IDN)", "allow_idna", "idn_support_enabled"),
        (
            "Allow multiple connections from the same IP address",
            "allow_multiple_connections_per_ip",
            "enable_multi_connections_from_same_ip",
        ),
        (
            "Allow multiple connections from the same Peer ID",
            "allow_multiple_connections_per_pid",
            "enable_multi_connections_from_same_peer_id",
        ),
        ("Validate HTTPS tracker certificates", "validate_https_trackers", "validate_https_tracker_certificate"),
        ("Server-side request forgery (SSRF) mitigation", "ssrf_mitigation", "ssrf_mitigation"),
        (
            "Disallow connection to peers on privileged ports",
            "no_connect_privileged_ports",
            "block_peers_on_privileged_ports",
        ),
    ] {
        if has_setting(section) {
            rows.flag(title, section, Shared(name));
        }
    }
}

fn announces(rows: &mut Rows) {
    let slots = [("Fixed slots", 0), ("Upload rate based", 1)];
    rows.choice("Upload slots behavior", "choking_algorithm", "upload_slots_behavior", &slots);
    let choking = [("Round-robin", 0), ("Fastest upload", 1), ("Anti-leech", 2)];
    rows.choice("Upload choking algorithm", "seed_choking_algorithm", "upload_choking_algorithm", &choking);
    let title = "Always announce to all trackers in a tier";
    rows.flag(title, "announce_to_all_trackers", Shared("announce_to_all_trackers"));
    rows.flag("Always announce to all tiers", "announce_to_all_tiers", Shared("announce_to_all_tiers"));
    rows.text("IP address reported to trackers (requires restart)", "announce_ip", "announce_ip");
    let title = "Port reported to trackers (requires restart) [0: listening port]";
    rows.number(title, "announce_port", "announce_port", PORTS, "", None);
    let name = "max_concurrent_http_announces";
    rows.number("Max concurrent HTTP announces", name, name, ANY, "", None);
    let title = "Stop tracker timeout [0: disabled]";
    rows.number(title, "stop_tracker_timeout", "stop_tracker_timeout", ANY, "s", DISABLED);
}

#[cfg(test)]
mod tests {
    use super::addresses_of;

    #[test]
    fn addresses_belong_to_the_interface() {
        let known = [("lo", "127.0.0.1"), ("eth0", "10.0.0.2")];
        let known = known.map(|(name, address)| (name.to_owned(), vec![address.to_owned()]));
        let of = |interface, saved| -> Vec<String> {
            addresses_of(&known, interface, saved).into_iter().map(|(_, address)| address).collect()
        };
        assert_eq!(of("", ""), ["", "0.0.0.0", "::", "127.0.0.1", "10.0.0.2"]);
        assert_eq!(of("eth0", "10.0.0.2"), ["", "0.0.0.0", "::", "10.0.0.2"]);
        assert_eq!(of("eth0", "127.0.0.1"), ["", "0.0.0.0", "::", "10.0.0.2", "127.0.0.1"]);
    }
}
