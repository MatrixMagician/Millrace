//! The advanced options. Ported from upstream's `advancedsettings.cpp`, with the rows that count on Linux.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{Align, DropDown, Grid, Label, StringList, Widget};
use mr_engine::has_setting;
use mr_webapi::interfaces;

use crate::number_field::name_least;
use crate::option_fields::{Fields, Numbers, Place};
use crate::option_pages::{link, with_unit};
use crate::path_field::PathField;
use crate::texts::{fill, tr, tr_as};

use Place::{Flag, Number, Shared};

const LIBTORRENT: &str = "https://www.libtorrent.org/reference-Settings.html";
const BDECODING: &str = "https://www.libtorrent.org/reference-Bdecoding.html#bdecode()";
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
        self.attach(&title, link(&tr("AdvancedSettings", "Open documentation"), documentation).upcast_ref());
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
        name_of_least: Option<&str>,
    ) {
        let field = self.fields.number(Shared(name), numbers);
        name_of_least.inspect(|name| name_least(&field, name));
        self.row(title, section, &with_unit(&field, unit));
    }

    fn choice<S: AsRef<str>, T: Clone + Into<serde_json::Value>>(
        &mut self,
        title: &str,
        section: Section,
        name: &'static str,
        choices: &[(S, T)],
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
    let disabled = tr("AdvancedSettings", "0 (disabled)");
    let wiki = "https://github.com/qbittorrent/qBittorrent/wiki/Explanation-of-Options-in-qBittorrent#Advanced";
    rows.header(&tr("AdvancedSettings", "qBittorrent Section"), wiki);
    let storages = [
        (&tr("AdvancedSettings", "Fastresume files"), "Legacy"),
        (&tr("AdvancedSettings", "SQLite database (experimental)"), "SQLite"),
    ];
    rows.choice(
        &tr("AdvancedSettings", "Resume data storage type (requires restart)"),
        "",
        "resume_data_storage_type",
        &storages,
    );
    let removals = [
        (&tr("AdvancedSettings", "Delete files permanently"), "Delete"),
        (&tr("AdvancedSettings", "Move files to trash (if possible)"), "MoveToTrash"),
    ];
    rows.choice(
        &tr("AdvancedSettings", "Torrent content removing mode"),
        "",
        "torrent_content_remove_option",
        &removals,
    );
    network(rows);
    rows.number(
        &tr_as(
            "AdvancedSettings",
            "Save resume data interval [0: disabled]",
            "How often the fastresume file is saved.",
        ),
        "",
        "save_resume_data_interval",
        ANY,
        &tr_as("AdvancedSettings", " min", " minutes"),
        Some(&disabled),
    );
    rows.number(
        &tr_as("AdvancedSettings", "Save statistics interval [0: disabled]", "How often the statistics file is saved."),
        "",
        "save_statistics_interval",
        ANY,
        &tr_as("AdvancedSettings", " min", " minutes"),
        Some(&disabled),
    );
    let mebibytes = Numbers::new(1, i32::MAX / 1024 / 1024).times(1024 * 1024);
    rows.number(
        &tr("AdvancedSettings", ".torrent file size limit"),
        "",
        "torrent_file_size_limit",
        mebibytes,
        &tr("AdvancedSettings", " MiB"),
        None,
    );
    rows.flag(&tr("AdvancedSettings", "Confirm torrent recheck"), "", Shared("confirm_torrent_recheck"));
    rows.flag(&tr("AdvancedSettings", "Recheck torrents on completion"), "", Shared("recheck_completed_torrents"));
    let name = rows.text(&tr("AdvancedSettings", "Customize application instance name"), "", "app_instance_name");
    name.set_tooltip_text(Some(&tr(
        "AdvancedSettings",
        "It appends the text to the window title to help distinguish qBittorrent instances",
    )));
    let interval = Numbers::new(30, 99_999);
    rows.number(
        &tr("AdvancedSettings", "Refresh interval"),
        "",
        "refresh_interval",
        interval,
        &tr_as("AdvancedSettings", " ms", " milliseconds"),
        None,
    );
    rows.flag(&tr("AdvancedSettings", "Resolve peer host names"), "", Shared("resolve_peer_host_names"));
    rows.flag(&tr("AdvancedSettings", "Resolve peer countries"), "", Shared("resolve_peer_countries"));
    rows.flag(&tr("AdvancedSettings", "Display notifications"), "", Flag("GUI/Notifications/Enabled", true));
    rows.flag(
        &tr("AdvancedSettings", "Display notifications for added torrents"),
        "",
        Flag("Application/GUI/Notifications/TorrentAdded", false),
    );
    let timeout = rows.fields.number(Number("GUI/Notifications/Timeout", -1), Numbers::new(-1, i32::MAX));
    let title = &tr("AdvancedSettings", "Notification timeout [0: infinite, -1: system default]");
    rows.row(title, "", &with_unit(&timeout, &tr_as("AdvancedSettings", " ms", " milliseconds")));
    rows.flag(&tr("AdvancedSettings", "Confirm removal of all tags"), "", Shared("confirm_remove_all_tags"));
    let title = &tr("AdvancedSettings", "Confirm removal of tracker from all torrents");
    rows.flag(title, "", Shared("confirm_remove_tracker_from_all_torrents"));
    let title = &tr("AdvancedSettings", "Reannounce to all trackers when IP or port changed");
    rows.flag(title, "", Shared("reannounce_when_address_changed"));
    rows.flag(&tr("AdvancedSettings", "Download tracker's favicon"), "", Flag("GUI/DownloadTrackerFavicon", false));
    let history = rows.fields.number(Number("AddNewTorrentDialog/SavePathHistoryLength", 8), Numbers::new(0, 99));
    rows.row(&tr("AdvancedSettings", "Save path history length"), "", &history);
    let speed_graphs = rows.flag(&tr("AdvancedSettings", "Enable speed graphs"), "", Flag("SpeedWidget/Enabled", true));
    rows.flag(
        &tr("AdvancedSettings", "Enable icons in menus"),
        "",
        Flag("Preferences/Advanced/EnableIconsInMenus", true),
    );
    let title = &tr("AdvancedSettings", "Attach \"Add new torrent\" dialog to main window");
    rows.flag(title, "", Flag("AddNewTorrentDialog/Attached", false));
    rows.flag(&tr("AdvancedSettings", "Enable embedded tracker"), "", Shared("enable_embedded_tracker"));
    rows.number(
        &tr("AdvancedSettings", "Embedded tracker port"),
        "",
        "embedded_tracker_port",
        Numbers::new(1, 65_535),
        "",
        None,
    );
    let title = &tr("AdvancedSettings", "Enable port forwarding for embedded tracker");
    rows.flag(title, "", Shared("embedded_tracker_port_forwarding"));
    let ignores = rows.fields.check(Shared("ignore_ssl_errors"), "");
    ignores.set_tooltip_text(Some(&tr(
        "AdvancedSettings",
        "Affects certificate validation and non-torrent protocol activities (e.g. RSS feeds, program \
        updates, torrent files, geoip db, etc)",
    )));
    rows.row(&tr("AdvancedSettings", "Ignore SSL errors"), "", &ignores);
    let python = PathField::for_file(&tr("AdvancedSettings", "Select Python Executable"), &[]);
    python.entry.set_placeholder_text(Some(&tr("AdvancedSettings", "(Auto detect if empty)")));
    python.entry.set_width_chars(32);
    let python = rows.fields.path(Shared("python_executable_path"), python);
    rows.row(&tr("AdvancedSettings", "Python executable path (may require restart)"), "", &python.widget);
    rows.flag(&tr("AdvancedSettings", "Start BitTorrent session in paused state"), "", Shared("start_paused"));
    let title = &tr("AdvancedSettings", "BitTorrent session shutdown timeout [-1: unlimited]");
    let seconds = Numbers::new(-1, i32::MAX);
    rows.number(
        title,
        "",
        "shutdown_timeout",
        seconds,
        &tr_as("AdvancedSettings", " sec", " seconds"),
        Some(&tr("AdvancedSettings", "-1 (unlimited)")),
    );
    speed_graphs
}

/// The addresses to choose from belong to the interface that is selected.
fn network(rows: &mut Rows) {
    const INTERFACE: Place = Shared("current_network_interface");
    const ADDRESS: Place = Shared("current_interface_address");
    let known = Rc::new(interfaces());
    let any = tr_as("AdvancedSettings", "Any interface", "i.e. Any network interface");
    let mut offered = vec![(&*any, "")];
    offered.extend(known.iter().map(|(name, _)| (name.as_str(), name.as_str())));
    let saved = rows.fields.string(INTERFACE);
    let title = rows.fields.string(Shared("current_interface_name"));
    if !offered.iter().any(|(_, name)| *name == saved) {
        offered.push((&title, &saved));
    }
    let interface = rows.fields.choice(INTERFACE, &offered);
    let names: Vec<String> = offered.iter().map(|(_, name)| (*name).to_owned()).collect();
    rows.row(&tr("AdvancedSettings", "Network interface"), "", &interface);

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
    rows.row(&tr("AdvancedSettings", "Optional IP address to bind to"), "", &choice);
}

/// Titles with the addresses that they stand for. The saved one is always among them.
fn addresses_of(known: &[(String, Vec<String>)], interface: &str, saved: &str) -> Vec<(String, String)> {
    let general = [
        (tr("AdvancedSettings", "All addresses"), ""),
        (tr("AdvancedSettings", "All IPv4 addresses"), "0.0.0.0"),
        (tr("AdvancedSettings", "All IPv6 addresses"), "::"),
    ];
    let mut offered: Vec<_> =
        general.into_iter().map(|(title, address)| (title.into_owned(), address.to_owned())).collect();
    let own = known.iter().filter(|(name, _)| interface.is_empty() || name == interface);
    offered.extend(own.flat_map(|(_, addresses)| addresses).map(|address| (address.clone(), address.clone())));
    if !offered.iter().any(|(_, address)| address == saved) {
        offered.push((saved.to_owned(), saved.to_owned()));
    }
    offered
}

fn session(rows: &mut Rows) {
    let is_2_1 = has_setting("webtorrent_stun_server");
    rows.header(&tr("AdvancedSettings", "libtorrent Section"), LIBTORRENT);
    rows.number(&tr("AdvancedSettings", "Bdecode depth limit"), BDECODING, "bdecode_depth_limit", ANY, "", None);
    rows.number(&tr("AdvancedSettings", "Bdecode token limit"), BDECODING, "bdecode_token_limit", ANY, "", None);
    let threads = Numbers::new(1, 1024);
    rows.number(
        &tr("AdvancedSettings", "Asynchronous I/O threads"),
        "aio_threads",
        "async_io_threads",
        threads,
        "",
        None,
    );
    rows.number(&tr("AdvancedSettings", "Hashing threads"), "hashing_threads", "hashing_threads", threads, "", None);
    rows.number(&tr("AdvancedSettings", "File pool size"), "file_pool_size", "file_pool_size", POSITIVE, "", None);
    let title = &tr("AdvancedSettings", "Outstanding memory when checking torrents");
    rows.number(title, "checking_mem_usage", "checking_memory_use", threads, &tr("AdvancedSettings", " MiB"), None);
    let queue = Numbers::new(1, i32::MAX / 1024).times(1024);
    rows.number(
        &tr("AdvancedSettings", "Disk queue size"),
        "max_queued_disk_bytes",
        "disk_queue_size",
        queue,
        &tr("AdvancedSettings", " KiB"),
        None,
    );
    let kinds = [
        (&tr("AdvancedSettings", "Default"), 0),
        (&tr("AdvancedSettings", "Memory mapped files"), 1),
        (&tr("AdvancedSettings", "POSIX-compliant"), 2),
        (&tr("AdvancedSettings", "Simple pread/pwrite"), 3),
        (&tr("AdvancedSettings", "Pread/pwrite"), 4),
    ];
    let kinds = if is_2_1 { &kinds[..] } else { &kinds[..4] };
    let section = "https://www.libtorrent.org/single-page-ref.html#default-disk-io-constructor";
    rows.choice(&tr("AdvancedSettings", "Disk IO type (requires restart)"), section, "disk_io_type", kinds);
    let modes = [
        (&tr("AdvancedSettings", "Disable OS cache"), 0),
        (&tr("AdvancedSettings", "Enable OS cache"), 1),
        (&tr("AdvancedSettings", "Write-through"), 2),
    ];
    rows.choice(&tr("AdvancedSettings", "Disk IO read mode"), "disk_io_read_mode", "disk_io_read_mode", &modes[..2]);
    rows.choice(&tr("AdvancedSettings", "Disk IO write mode"), "disk_io_write_mode", "disk_io_write_mode", &modes);
    let section = "https://www.libtorrent.org/single-page-ref.html#piece_extent_affinity";
    rows.flag(&tr("AdvancedSettings", "Use piece extent affinity"), section, Shared("enable_piece_extent_affinity"));
    rows.flag(
        &tr("AdvancedSettings", "Send upload piece suggestions"),
        "suggest_mode",
        Shared("enable_upload_suggestions"),
    );
    let title = &tr("AdvancedSettings", "Send buffer watermark");
    rows.number(
        title,
        "send_buffer_watermark",
        "send_buffer_watermark",
        POSITIVE,
        &tr("AdvancedSettings", " KiB"),
        None,
    );
    let title = &tr("AdvancedSettings", "Send buffer low watermark");
    rows.number(
        title,
        "send_buffer_low_watermark",
        "send_buffer_low_watermark",
        POSITIVE,
        &tr("AdvancedSettings", " KiB"),
        None,
    );
    let title = &tr("AdvancedSettings", "Send buffer watermark factor");
    rows.number(title, "send_buffer_watermark_factor", "send_buffer_watermark_factor", POSITIVE, "%", None);
    connections(rows);
    announces(rows);
    let percent = Numbers::new(0, 100);
    rows.number(
        &tr("AdvancedSettings", "Peer turnover disconnect percentage"),
        "peer_turnover",
        "peer_turnover",
        percent,
        "%",
        None,
    );
    let title = &tr("AdvancedSettings", "Peer turnover threshold percentage");
    rows.number(title, "peer_turnover", "peer_turnover_cutoff", percent, "%", None);
    let title = &tr("AdvancedSettings", "Peer turnover disconnect interval");
    rows.number(
        title,
        "peer_turnover",
        "peer_turnover_interval",
        Numbers::new(30, 3600),
        &tr_as("AdvancedSettings", " s", " seconds"),
        None,
    );
    let title = &tr("AdvancedSettings", "Maximum outstanding requests to a single peer");
    rows.number(title, "max_out_request_queue", "request_queue_size", POSITIVE, "", None);
    let title = &tr("AdvancedSettings", "Maximum outstanding block requests from a peer");
    rows.number(title, "max_allowed_in_request_queue", "max_outstanding_block_requests", POSITIVE, "", None);
    let nodes = rows.text(&tr("AdvancedSettings", "DHT bootstrap nodes"), "dht_bootstrap_nodes", "dht_bootstrap_nodes");
    nodes.set_placeholder_text(Some(&tr("AdvancedSettings", "Resets to default if empty")));
    if is_2_1 {
        let title = &tr("AdvancedSettings", "STUN server for WebTorrent NAT traversal");
        rows.text(title, "webtorrent_stun_server", "webtorrent_stun_server");
    }
    let (quantity, length, variance) = (Numbers::new(1, 16), Numbers::new(0, 7), Numbers::new(-7, 7));
    for (title, name, numbers) in [
        (&tr("AdvancedSettings", "I2P inbound quantity"), "i2p_inbound_quantity", quantity),
        (&tr("AdvancedSettings", "I2P outbound quantity"), "i2p_outbound_quantity", quantity),
        (&tr("AdvancedSettings", "I2P inbound length"), "i2p_inbound_length", length),
        (&tr("AdvancedSettings", "I2P outbound length"), "i2p_outbound_length", length),
        (&tr("AdvancedSettings", "I2P inbound length variance"), "i2p_inbound_length_variance", variance),
        (&tr("AdvancedSettings", "I2P outbound length variance"), "i2p_outbound_length_variance", variance),
    ] {
        if has_setting(name) {
            rows.number(title, name, name, numbers, "", None);
        }
    }
}

fn connections(rows: &mut Rows) {
    let disabled = tr("AdvancedSettings", "0 (disabled)");
    rows.number(
        &tr("AdvancedSettings", "Outgoing connections per second"),
        "connection_speed",
        "connection_speed",
        ANY,
        "",
        None,
    );
    let title = &tr("AdvancedSettings", "Allow outgoing connections when seeding");
    rows.flag(title, "seeding_outgoing_connections", Shared("seeding_outgoing_connections"));
    let system = tr("AdvancedSettings", "0 (system default)");
    let title = &tr("AdvancedSettings", "Socket send buffer size [0: system default]");
    rows.number(
        title,
        "send_socket_buffer_size",
        "socket_send_buffer_size",
        KIBIBYTES,
        &tr("AdvancedSettings", " KiB"),
        Some(&system),
    );
    let title = &tr("AdvancedSettings", "Socket receive buffer size [0: system default]");
    rows.number(
        title,
        "recv_socket_buffer_size",
        "socket_receive_buffer_size",
        KIBIBYTES,
        &tr("AdvancedSettings", " KiB"),
        Some(&system),
    );
    rows.number(
        &tr("AdvancedSettings", "Socket backlog size"),
        "listen_queue_size",
        "socket_backlog_size",
        POSITIVE,
        "",
        None,
    );
    let title = &tr("AdvancedSettings", "Outgoing ports (Min) [0: disabled]");
    rows.number(title, "outgoing_port", "outgoing_ports_min", PORTS, "", Some(&disabled));
    let title = &tr("AdvancedSettings", "Outgoing ports (Max) [0: disabled]");
    rows.number(title, "outgoing_port", "outgoing_ports_max", PORTS, "", Some(&disabled));
    let (title, name) = (&tr("AdvancedSettings", "UPnP lease duration [0: permanent lease]"), "upnp_lease_duration");
    rows.number(
        title,
        name,
        name,
        ANY,
        &tr_as("AdvancedSettings", " s", " seconds"),
        Some(&tr("AdvancedSettings", "0 (permanent lease)")),
    );
    let title = &tr("AdvancedSettings", "Differentiated Services Code Point (DSCP) for connections to peers");
    rows.number(title, "peer_dscp", "peer_tos", Numbers::new(0, 255), "", None);
    let modes =
        [(&tr("AdvancedSettings", "Prefer TCP"), 0), (&tr("AdvancedSettings", "Peer proportional (throttles TCP)"), 1)];
    let title = tr_as("AdvancedSettings", "%1-TCP mixed mode algorithm", "uTP-TCP mixed mode algorithm");
    rows.choice(&fill(&title, &["μTP"]), "mixed_mode_algorithm", "utp_tcp_mixed_mode", &modes);
    let title = &tr("AdvancedSettings", "Internal hostname resolver cache expiry interval");
    rows.number(
        title,
        "resolver_cache_timeout",
        "hostname_cache_ttl",
        ANY,
        &tr_as("AdvancedSettings", " s", " seconds"),
        None,
    );
    for (title, section, name) in [
        (&tr("AdvancedSettings", "Support internationalized domain name (IDN)"), "allow_idna", "idn_support_enabled"),
        (
            &tr("AdvancedSettings", "Allow multiple connections from the same IP address"),
            "allow_multiple_connections_per_ip",
            "enable_multi_connections_from_same_ip",
        ),
        (
            &tr("AdvancedSettings", "Allow multiple connections from the same Peer ID"),
            "allow_multiple_connections_per_pid",
            "enable_multi_connections_from_same_peer_id",
        ),
        (
            &tr("AdvancedSettings", "Validate HTTPS tracker certificates"),
            "validate_https_trackers",
            "validate_https_tracker_certificate",
        ),
        (
            &tr("AdvancedSettings", "Server-side request forgery (SSRF) mitigation"),
            "ssrf_mitigation",
            "ssrf_mitigation",
        ),
        (
            &tr("AdvancedSettings", "Disallow connection to peers on privileged ports"),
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
    let disabled = tr("AdvancedSettings", "0 (disabled)");
    let slots = [(&tr("AdvancedSettings", "Fixed slots"), 0), (&tr("AdvancedSettings", "Upload rate based"), 1)];
    rows.choice(&tr("AdvancedSettings", "Upload slots behavior"), "choking_algorithm", "upload_slots_behavior", &slots);
    let choking = [
        (&tr("AdvancedSettings", "Round-robin"), 0),
        (&tr("AdvancedSettings", "Fastest upload"), 1),
        (&tr("AdvancedSettings", "Anti-leech"), 2),
    ];
    rows.choice(
        &tr("AdvancedSettings", "Upload choking algorithm"),
        "seed_choking_algorithm",
        "upload_choking_algorithm",
        &choking,
    );
    let title = &tr("AdvancedSettings", "Always announce to all trackers in a tier");
    rows.flag(title, "announce_to_all_trackers", Shared("announce_to_all_trackers"));
    rows.flag(
        &tr("AdvancedSettings", "Always announce to all tiers"),
        "announce_to_all_tiers",
        Shared("announce_to_all_tiers"),
    );
    rows.text(
        &tr("AdvancedSettings", "IP address reported to trackers (requires restart)"),
        "announce_ip",
        "announce_ip",
    );
    let title = &tr("AdvancedSettings", "Port reported to trackers (requires restart) [0: listening port]");
    rows.number(title, "announce_port", "announce_port", PORTS, "", None);
    let name = "max_concurrent_http_announces";
    rows.number(&tr("AdvancedSettings", "Max concurrent HTTP announces"), name, name, ANY, "", None);
    let title = &tr("AdvancedSettings", "Stop tracker timeout [0: disabled]");
    rows.number(
        title,
        "stop_tracker_timeout",
        "stop_tracker_timeout",
        ANY,
        &tr_as("AdvancedSettings", " s", " seconds"),
        Some(&disabled),
    );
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
