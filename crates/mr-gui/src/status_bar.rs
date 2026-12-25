//! The bar at the bottom of the window. Ported from upstream's `statusbar.cpp`.

use std::sync::Arc;

use gtk4::prelude::*;
use gtk4::{Button, Image, Label, Orientation, Separator, ToggleButton};
use mr_config::SettingsStore;
use mr_core::SessionStatus;
use mr_net::{friendly_speed, friendly_unit};

use crate::icons;
use crate::texts::{fill, tr};

pub struct StatusBar {
    pub widget: gtk4::Box,
    settings: Arc<SettingsStore>,
    free_space: Item<Label>,
    addresses: Item<Label>,
    dht: Item<Label>,
    connection: Button,
    alternative_limits: ToggleButton,
    download: Label,
    upload: Label,
}

/// A part of the bar that comes and goes with the line behind it.
struct Item<T> {
    widget: T,
    separator: Separator,
}

impl<T: IsA<gtk4::Widget>> Item<T> {
    fn set_visible(&self, is_visible: bool) {
        self.widget.set_visible(is_visible);
        self.separator.set_visible(is_visible);
    }
}

impl StatusBar {
    /// Calls `on_alternative_limits` when the user switches between the two pairs of speed limits.
    pub fn new(settings: Arc<SettingsStore>, on_alternative_limits: impl Fn(bool) + 'static) -> Self {
        let widget = gtk4::Box::builder().orientation(Orientation::Horizontal).spacing(6).build();
        // Upstream keeps everything at the right end.
        widget.append(&gtk4::Box::builder().hexpand(true).build());
        let separator = || {
            let separator = Separator::new(Orientation::Vertical);
            widget.append(&separator);
            separator
        };
        let label = || {
            let label = Label::new(None);
            widget.append(&label);
            Item { widget: label, separator: separator() }
        };
        let (free_space, addresses, dht) = (label(), label(), label());
        let connection =
            Button::builder().has_frame(false).focusable(false).action_name("win.connection-options").build();
        widget.append(&connection);
        separator();
        let alternative_limits = ToggleButton::builder().has_frame(false).focusable(false).build();
        alternative_limits.connect_clicked(move |button| on_alternative_limits(button.is_active()));
        widget.append(&alternative_limits);
        separator();
        let speed = |icon| {
            let label = Label::new(None);
            let content = gtk4::Box::new(Orientation::Horizontal, 4);
            content.append(&Image::from_icon_name(&icons::name(icon)));
            content.append(&label);
            let button = Button::builder().has_frame(false).focusable(false).child(&content);
            widget.append(&button.action_name("win.speed-limits").build());
            label
        };
        let download = speed("downloading");
        separator();
        let upload = speed("upload");
        let bar =
            Self { widget, settings, free_space, addresses, dht, connection, alternative_limits, download, upload };
        bar.update(&SessionStatus { free_disk_space: -1, ..SessionStatus::default() });
        bar
    }

    /// Takes over new figures of the session, and settings that changed.
    pub fn update(&self, status: &SessionStatus) {
        let is_on = |key, default| self.settings.get(key, default);
        self.free_space.set_visible(is_on("Preferences/General/StatusbarFreeDiskSpaceDisplayed", false));
        self.free_space
            .widget
            .set_text(&(tr("StatusBar", "Free space: ").into_owned() + &size(status.free_disk_space)));
        self.addresses.set_visible(is_on("Preferences/General/StatusbarExternalIPDisplayed", false));
        self.addresses.widget.set_text(&addresses(&status.external_ipv4, &status.external_ipv6));
        self.dht.set_visible(is_on("BitTorrent/Session/DHTEnabled", true));
        self.dht.widget.set_text(&fill(&tr("StatusBar", "DHT: %1 nodes"), &[&status.dht_nodes.to_string()]));

        let (icon, tooltip) = connection(status);
        self.connection.set_icon_name(&icons::name(icon));
        self.connection
            .set_tooltip_markup(Some(&format!("<b>{}</b>\n{tooltip}", tr("StatusBar", "Connection Status:"))));

        let is_alternative = status.uses_alternative_limits;
        self.alternative_limits.set_active(is_alternative);
        self.alternative_limits.set_icon_name(&icons::name(if is_alternative { "slow" } else { "slow_off" }));
        let hint = if is_alternative {
            tr("StatusBar", "Click to switch to regular speed limits")
        } else {
            tr("StatusBar", "Click to switch to alternative speed limits")
        };
        self.alternative_limits.set_tooltip_text(Some(&hint));

        let download = (status.payload_download_rate, status.download_limit, status.total_payload_download);
        self.download.set_text(&speed(download));
        let upload = (status.payload_upload_rate, status.upload_limit, status.total_payload_upload);
        self.upload.set_text(&speed(upload));
    }
}

fn size(bytes: i64) -> String {
    friendly_unit(bytes.try_into().ok())
}

/// The rate, the limit if there is one, and the bytes since the start.
fn speed((rate, limit, total): (i64, i32, i64)) -> String {
    let limit = if limit > 0 { format!(" [{}]", friendly_speed(limit.try_into().ok())) } else { String::new() };
    format!("{}{limit} ({})", friendly_speed(rate.try_into().ok()), size(total))
}

fn addresses(ipv4: &str, ipv6: &str) -> String {
    match (ipv4, ipv6) {
        ("", "") => tr("StatusBar", "External IP: N/A").into_owned(),
        (one, "") | ("", one) => fill(&tr("StatusBar", "External IP: %1%2"), &[one, ""]),
        (ipv4, ipv6) => fill(&tr("StatusBar", "External IPs: %1, %2"), &[ipv4, ipv6]),
    }
}

/// The name of the icon and the explanation.
fn connection(status: &SessionStatus) -> (&'static str, String) {
    if !status.is_listening {
        let text = tr(
            "StatusBar",
            "Offline. This usually means that qBittorrent failed to listen on the selected port for incoming connections.",
        );
        ("disconnected", text.into_owned())
    } else if status.has_incoming_connections {
        ("connected", tr("StatusBar", "Online").into_owned())
    } else {
        let text = tr("StatusBar", "No direct connections. This may indicate network configuration problems.");
        ("firewalled", format!("<i>{text}</i>"))
    }
}

#[cfg(test)]
mod tests {
    use mr_core::SessionStatus;

    use super::{addresses, connection, speed};

    #[test]
    fn speeds() {
        let text = |figures| speed(figures).replace('\u{a0}', " ");
        assert_eq!(text((1536, 0, 0)), "1.5 KiB/s (0 B)");
        assert_eq!(text((0, 10_240, 1_048_576)), "0 B/s [10.0 KiB/s] (1.0 MiB)");
    }

    #[test]
    fn external_addresses() {
        assert_eq!(addresses("", ""), "External IP: N/A");
        assert_eq!(addresses("192.0.2.1", ""), "External IP: 192.0.2.1");
        assert_eq!(addresses("", "2001:db8::1"), "External IP: 2001:db8::1");
        assert_eq!(addresses("192.0.2.1", "2001:db8::1"), "External IPs: 192.0.2.1, 2001:db8::1");
    }

    #[test]
    fn connections() {
        let icon = |is_listening, has_incoming_connections| {
            connection(&SessionStatus { is_listening, has_incoming_connections, ..SessionStatus::default() }).0
        };
        assert_eq!(
            [icon(false, true), icon(true, true), icon(true, false)],
            ["disconnected", "connected", "firewalled"]
        );
    }
}
