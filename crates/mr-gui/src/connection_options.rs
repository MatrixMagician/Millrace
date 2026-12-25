//! The options for connections and for the BitTorrent protocol. Ported from upstream's `optionsdialog.cpp` and
//! `optionsdialog.ui`.

use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{Button, CheckButton, Entry, Label, TextView, Widget, glib};
use mr_engine::has_setting;

use crate::add_dialog::{framed, row};
use crate::icons;
use crate::number_field::name_least;
use crate::option_fields::{Fields, Numbers, Place, follow};
use crate::option_pages::{append, column, label, link, table, with_unit, without_tags};
use crate::path_field::PathField;
use crate::texts::{Phrase, phrase, tr};

use Place::Shared;

const PORTS: Numbers = Numbers::new(1, 65_535);

/// With the file of the IP filter.
pub fn connection(fields: &Fields) -> (gtk4::Box, Entry) {
    let page = column();
    let protocol = fields.choice(
        Shared("bittorrent_protocol"),
        &[(tr("OptionsDialog", "TCP and μTP"), 0), ("TCP".into(), 1), ("μTP".into(), 2)],
    );
    page.append(&table(&[(&tr("OptionsDialog", "Peer connection protocol:"), &protocol)]));

    let listening = column();
    let port = fields.number(Shared("listen_port"), Numbers::new(0, 65_535));
    name_least(&port, &tr("OptionsDialog", "Any"));
    port.set_tooltip_text(Some(&tr("OptionsDialog", "Set to 0 to let your system pick an unused port")));
    let random = Button::with_label(&tr("OptionsDialog", "Random"));
    let shown = port.clone();
    random.connect_clicked(move |_| shown.set_value(f64::from(glib::random_int_range(1024, 65_536))));
    let title = label(&tr("OptionsDialog", "Port used for incoming connections:"));
    listening.append(&row(&[title.upcast_ref(), port.upcast_ref(), random.upcast_ref()]));
    listening.append(
        &fields.check(Shared("upnp"), &tr("OptionsDialog", "Use UPnP / NAT-PMP port forwarding from my router")),
    );
    page.append(&framed(&tr("OptionsDialog", "Listening Port"), &listening));

    let limits = column();
    for (name, title, least, default) in [
        ("max_connec", &tr("OptionsDialog", "Global maximum number of connections:"), 2, 500),
        ("max_connec_per_torrent", &tr("OptionsDialog", "Maximum number of connections per torrent:"), 2, 100),
        ("max_uploads", &tr("OptionsDialog", "Global maximum number of upload slots:"), 0, 8),
        ("max_uploads_per_torrent", &tr("OptionsDialog", "Maximum number of upload slots per torrent:"), 0, 4),
    ] {
        let (switch, number) = fields.limit(Shared(name), title, Numbers::new(least, i32::MAX), default);
        limits.append(&row(&[switch.upcast_ref(), number.upcast_ref()]));
    }
    page.append(&framed(&tr("OptionsDialog", "Connections Limits"), &limits));

    let i2p = column();
    let host = fields.trimmed(Shared("i2p_address"));
    let port = fields.number(Shared("i2p_port"), PORTS);
    let mixed = fields.check(Shared("i2p_mixed_mode"), &tr("OptionsDialog", "Mixed mode"));
    mixed.set_tooltip_text(Some(&without_tags(&tr(
        "OptionsDialog",
        "<html><head/><body><p>If \"mixed mode\" is enabled I2P torrents are allowed to also get peers from other \
        sources than the tracker, and connect to regular IPs, not providing any anonymization. This may be useful if \
        the user is not interested in the anonymization of I2P, but still wants to be able to connect to I2P \
        peers.</p></body></html>",
    ))));
    append(&i2p, &[&table(&[(&tr("OptionsDialog", "Host:"), &host), (&tr("OptionsDialog", "Port:"), &port)]), &mixed]);
    // libtorrent 2.1 brought both.
    if has_setting("webtorrent_stun_server") {
        let title = &tr("OptionsDialog", "Enable I2P Peer Exchange (I2P PeX) to find more peers (requires restart)");
        i2p.append(&fields.check(Shared("i2p_pex_enabled"), title));
    }
    page.append(&fields.group(Shared("i2p_enabled"), &tr("OptionsDialog", "I2P (experimental)"), &i2p).0);
    page.append(&framed(&tr("OptionsDialog", "Proxy Server"), &proxy(fields)));

    let filter = column();
    let enabled = fields.check(Shared("ip_filter_enabled"), &tr("OptionsDialog", "Filter path (.dat, .p2p, .p2b):"));
    let kinds: &[(&str, &[&str])] = &[
        (&tr("OptionsDialog", "All supported filters"), &["*.dat", "*.p2p", "*.p2b"]),
        (".dat", &["*.dat"]),
        (".p2p", &["*.p2p"]),
        (".p2b", &["*.p2b"]),
    ];
    let file = fields
        .path(Shared("ip_filter_path"), PathField::for_file(&tr("OptionsDialog", "Choose an IP filter file"), kinds));
    let reload = Button::builder()
        .icon_name(icons::name("view-refresh"))
        .tooltip_text(tr("OptionsDialog", "Reload the filter"))
        .action_name("options.reload-filter")
        .build();
    file.widget.append(&reload);
    follow(&enabled, &file.widget);
    let bans = Button::builder()
        .label(tr("OptionsDialog", "Manually banned IP addresses..."))
        .action_name("options.ban-list")
        .halign(gtk4::Align::Start)
        .build();
    append(&filter, &[&enabled, &file.widget, &bans]);
    filter.append(&fields.check(Shared("ip_filter_trackers"), &tr("OptionsDialog", "Apply to trackers")));
    let title = Label::builder().label(tr("OptionsDialog", "IP Fi&ltering")).use_underline(true);
    let frame = framed("", &filter);
    frame.set_label_widget(Some(&title.mnemonic_widget(&enabled).build()));
    page.append(&frame);
    (page, file.entry)
}

/// Which parts of the proxy can be used, by its kind. Ported from `OptionsDialog::adjustProxyOptions`.
#[derive(Debug, PartialEq)]
struct Usable {
    server: bool,
    authentication: bool,
    /// Looking up names, RSS and general purposes.
    others: bool,
}

fn usable(kind: u32) -> Usable {
    // In the order of `KINDS`.
    let is_modern = kind == 2 || kind == 3;
    Usable { server: kind > 0, authentication: is_modern, others: is_modern }
}

/// Each with its name in the settings.
const KINDS: [(Phrase, &str); 4] = [
    (phrase("OptionsDialog", "(None)", ""), "None"),
    (phrase("OptionsDialog", "SOCKS4", ""), "SOCKS4"),
    (phrase("OptionsDialog", "SOCKS5", ""), "SOCKS5"),
    (phrase("OptionsDialog", "HTTP", ""), "HTTP"),
];

fn proxy(fields: &Fields) -> gtk4::Box {
    let proxy = column();
    let kind = fields.choice(Shared("proxy_type"), &KINDS.map(|(title, kind)| (title.tr(), kind)));
    let host = fields.trimmed(Shared("proxy_ip"));
    let port = fields.number(Shared("proxy_port"), PORTS);
    let server = table(&[(&tr("OptionsDialog", "Host:"), &host), (&tr("OptionsDialog", "Port:"), &port)]);
    let missing = label(&tr("OptionsDialog", "Some functions are unavailable with the chosen proxy type!"));
    let names =
        fields.check(Shared("proxy_hostname_lookup"), &tr("OptionsDialog", "Perform hostname lookup via proxy"));
    names.set_tooltip_text(Some(&tr("OptionsDialog", "If checked, hostname lookups are done via the proxy")));

    let password = fields.trimmed(Shared("proxy_password"));
    password.set_visibility(false);
    let account = column();
    account.append(&table(&[
        (&tr("OptionsDialog", "Username:"), &fields.trimmed(Shared("proxy_username"))),
        (&tr("OptionsDialog", "Password:"), &password),
    ]));
    account.append(&label(&tr("OptionsDialog", "Note: The password is saved unencrypted")));
    let (authentication, _) =
        fields.group_with_key(Shared("proxy_auth_enabled"), &tr("OptionsDialog", "A&uthentication"), &account);

    let peers = fields.check(Shared("proxy_peer_connections"), &tr("OptionsDialog", "Use proxy for peer connections"));
    peers.set_tooltip_text(Some(&tr(
        "OptionsDialog",
        "Otherwise, the proxy server is only used for tracker connections",
    )));
    let (torrents, _) =
        fields.group(Shared("proxy_bittorrent"), &tr("OptionsDialog", "Use proxy for BitTorrent purposes"), &peers);
    let rss = fields.check(Shared("proxy_rss"), &tr("OptionsDialog", "Use proxy for RSS purposes"));
    rss.set_tooltip_text(Some(&tr("OptionsDialog", "RSS feeds will use proxy")));
    let general = fields.check(Shared("proxy_misc"), &tr("OptionsDialog", "Use proxy for general purposes"));
    general.set_tooltip_text(Some(&tr(
        "OptionsDialog",
        "Search engine, software updates or anything else will use proxy",
    )));
    append(&proxy, &[&table(&[(&tr("OptionsDialog", "Type:"), &kind)]), &server, &missing, &names]);
    append(&proxy, &[&authentication, &torrents, &rss, &general]);

    let adjust = Rc::new(move |kind: u32| {
        let usable = usable(kind);
        server.set_sensitive(usable.server);
        torrents.set_sensitive(usable.server);
        authentication.set_sensitive(usable.authentication);
        [&names, &rss, &general].iter().for_each(|field| field.set_sensitive(usable.others));
        missing.set_visible(usable.server && !usable.others);
    });
    adjust(kind.selected());
    kind.connect_selected_notify(move |kind| adjust(kind.selected()));
    proxy
}

pub fn bittorrent(fields: &Fields) -> gtk4::Box {
    let page = column();
    let privacy = column();
    for (name, title, tooltip) in [
        (
            "dht",
            &tr("OptionsDialog", "Enable DHT (decentralized network) to find more peers"),
            &tr("OptionsDialog", "Find peers on the DHT network"),
        ),
        (
            "pex",
            &tr("OptionsDialog", "Enable Peer Exchange (PeX) to find more peers"),
            &tr("OptionsDialog", "Exchange peers with compatible Bittorrent clients (µTorrent, Vuze, ...)"),
        ),
        (
            "lsd",
            &tr("OptionsDialog", "Enable Local Peer Discovery to find more peers"),
            &tr("OptionsDialog", "Look for peers on your local network"),
        ),
    ] {
        let field = fields.check(Shared(name), title);
        field.set_tooltip_text(Some(tooltip));
        privacy.append(&field);
    }
    let modes = [
        (&tr("OptionsDialog", "Allow encryption"), 0),
        (&tr("OptionsDialog", "Require encryption"), 1),
        (&tr("OptionsDialog", "Disable encryption"), 2),
    ];
    let encryption = fields.choice(Shared("encryption"), &modes);
    encryption.set_tooltip_text(Some(&tr(
        "OptionsDialog",
        "Allow encryption: Connect to peers regardless of setting\nRequire encryption: Only connect \
        to peers with protocol encryption\nDisable encryption: Only connect to peers without protocol \
        encryption",
    )));
    let anonymous = fields.check(Shared("anonymous_mode"), &tr("OptionsDialog", "Enable anonymous mode"));
    anonymous.set_tooltip_text(Some(&tr("OptionsDialog", "Enable when using a proxy or a VPN connection")));
    let more = tr(
        "OptionsDialog",
        "(<a href=\"https://github.com/qbittorrent/qBittorrent/wiki/Anonymous-Mode\">More information</a>)",
    );
    let more = link(&more, "https://github.com/qbittorrent/qBittorrent/wiki/Anonymous-Mode");
    append(&privacy, &[&table(&[(&tr("OptionsDialog", "Encryption mode:"), &encryption)])]);
    privacy.append(&row(&[anonymous.upcast_ref(), more.upcast_ref()]));
    page.append(&framed(&tr("OptionsDialog", "Privacy"), &privacy));

    let unlimited = |name| {
        let field = fields.number(Shared(name), Numbers::new(-1, i32::MAX));
        name_least(&field, &tr("OptionsDialog", "∞"));
        field
    };
    page.append(&table(&[(
        &tr("OptionsDialog", "Maximum active checking torrents:"),
        &unlimited("max_active_checking_torrents"),
    )]));

    let queue = column();
    queue.append(&table(&[
        (&tr("OptionsDialog", "Maximum active downloads:"), &unlimited("max_active_downloads")),
        (&tr("OptionsDialog", "Maximum active uploads:"), &unlimited("max_active_uploads")),
        (&tr("OptionsDialog", "Maximum active torrents:"), &unlimited("max_active_torrents")),
    ]));
    let slow_rate =
        |name| with_unit(&fields.number(Shared(name), Numbers::new(0, 2_000_000)), &tr("OptionsDialog", " KiB/s"));
    let idle = fields.number(Shared("slow_torrent_inactive_timer"), Numbers::new(1, 999_999));
    let slow = table(&[
        (&tr("OptionsDialog", "Download rate threshold:"), &slow_rate("slow_torrent_dl_rate_threshold")),
        (&tr("OptionsDialog", "Upload rate threshold:"), &slow_rate("slow_torrent_ul_rate_threshold")),
        (&tr("OptionsDialog", "Torrent inactivity timer:"), &with_unit(&idle, &tr("OptionsDialog", " sec"))),
    ]);
    slow.set_tooltip_text(Some(&tr(
        "OptionsDialog",
        "A torrent will be considered slow if its download and upload rates stay below these values \
        for \"Torrent inactivity timer\" seconds",
    )));
    let title = &tr("OptionsDialog", "Do not count slow torrents in these limits");
    queue.append(&fields.group(Shared("dont_count_slow_torrents"), title, &slow).0);
    page.append(
        &fields.group_with_key(Shared("queueing_enabled"), &tr("OptionsDialog", "&Torrent Queueing"), &queue).0,
    );
    page.append(&framed(&tr("OptionsDialog", "Seeding Limits"), &seeding(fields)));

    let title = &tr("OptionsDialog", "A&utomatically append these trackers to new downloads:");
    page.append(
        &fields.group_with_key(Shared("add_trackers_enabled"), title, &fields.lines(Shared("add_trackers")).0).0,
    );
    let from_url = column();
    let fetched = TextView::builder().editable(false).sensitive(false).build();
    fetched.buffer().set_text(&fields.string(Shared("add_trackers_url_list")));
    let list = gtk4::ScrolledWindow::builder().child(&fetched).has_frame(true).min_content_height(110).build();
    let url = table(&[(&tr("OptionsDialog", "URL:"), &fields.trimmed(Shared("add_trackers_url")))]);
    append(&from_url, &[&url, &label(&tr("OptionsDialog", "Fetched trackers")), &list]);
    let title = &tr("OptionsDialog", "Automatically append trackers from URL to new downloads:");
    page.append(&fields.group(Shared("add_trackers_from_url_enabled"), title, &from_url).0);
    page
}

fn seeding(fields: &Fields) -> gtk4::Box {
    const MINUTES: Numbers = Numbers::new(0, 9_999_999);
    let seeding = column();
    let (ratio, number) = fields.ratio_limit(Shared("max_ratio"), &tr("OptionsDialog", "When ratio reaches"), 1.0);
    seeding.append(&row(&[ratio.upcast_ref(), number.upcast_ref()]));
    let mut switches = vec![ratio];
    for (name, title) in [
        ("max_seeding_time", &tr("OptionsDialog", "When total seeding time reaches")),
        ("max_inactive_seeding_time", &tr("OptionsDialog", "When inactive seeding time reaches")),
    ] {
        let (switch, number) = fields.limit(Shared(name), title, MINUTES, 1440);
        seeding.append(&row(&[
            switch.upcast_ref(),
            number.upcast_ref(),
            label(tr("OptionsDialog", " min").trim()).upcast_ref(),
        ]));
        switches.push(switch);
    }
    let modes =
        [(&tr("OptionsDialog", "Any of the above"), "MatchAny"), (&tr("OptionsDialog", "All the above"), "MatchAll")];
    let mode = fields.choice(Shared("share_limits_mode"), &modes);
    // The numbers are those of the Web API.
    let actions = [
        (&tr("OptionsDialog", "Stop torrent"), 0),
        (&tr("OptionsDialog", "Remove torrent"), 1),
        (&tr("OptionsDialog", "Remove torrent and its files"), 3),
        (&tr("OptionsDialog", "Enable super seeding for torrent"), 2),
    ];
    let action = fields.choice(Shared("max_ratio_act"), &actions);
    seeding.append(&row(&[mode.upcast_ref(), label(&tr("OptionsDialog", "then")).upcast_ref(), action.upcast_ref()]));
    enable_with_any(&switches, action.upcast_ref());
    seeding
}

fn enable_with_any(switches: &[CheckButton], target: &Widget) {
    let (all, enabled) = (switches.to_vec(), target.clone());
    let update = Rc::new(move || enabled.set_sensitive(all.iter().any(CheckButton::is_active)));
    update();
    for switch in switches {
        let update = Rc::clone(&update);
        switch.connect_toggled(move |_| update());
    }
}

#[cfg(test)]
mod tests {
    use super::{KINDS, Usable, usable};

    #[test]
    fn a_proxy_limits_what_can_go_through_it() {
        let of = |name: &str| usable(KINDS.iter().position(|(_, kind)| *kind == name).unwrap() as u32);
        assert_eq!(of("None"), Usable { server: false, authentication: false, others: false });
        assert_eq!(of("SOCKS4"), Usable { server: true, authentication: false, others: false });
        for kind in ["SOCKS5", "HTTP"] {
            assert_eq!(of(kind), Usable { server: true, authentication: true, others: true });
        }
    }
}
