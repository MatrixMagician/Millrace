//! The icon in the notification area. Ported from upstream's `desktopintegration.cpp` and the parts of
//! `mainwindow.cpp` and `uithememanager.cpp` about it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4::{IconLookupFlags, IconTheme, TextDirection, gdk, gdk_pixbuf, gio, glib};
use mr_config::SettingsStore;
use mr_core::SessionStatus;
use mr_desktop::{Picture, TrayEntry, TrayEvent, TrayIcon, TrayLook};
use mr_net::friendly_speed;
use tokio::runtime::Handle;

use crate::texts::{fill, tr, tr_as};
use crate::{MainWindow, icons, menus};

const ENABLED: &str = "Preferences/General/SystrayEnabled";
const STYLE: &str = "Appearance/TrayIconStyle";
/// In pixels. The desktop takes the one that suits it.
const SIZES: [i32; 5] = [16, 22, 32, 48, 64];
/// In pixels, as in the menus of the window.
const MENU_ICON_SIZE: i32 = 16;
/// How long the start of the program waits to hear whether there is a notification area.
const FIRST_WAIT: Duration = Duration::from_secs(2);

pub struct Tray {
    main: MainWindow,
    settings: Arc<SettingsStore>,
    runtime: Handle,
    icon: RefCell<Option<TrayIcon>>,
    /// The name of the icon that was drawn last.
    drawn: Cell<&'static str>,
    pictures: RefCell<Vec<Picture>>,
    /// The icons of the menu by their names, as PNG.
    menu_icons: RefCell<HashMap<&'static str, Vec<u8>>>,
}

impl Tray {
    /// Waits until it is known whether the window can hide.
    pub fn new(main: &MainWindow, settings: Arc<SettingsStore>, runtime: Handle) -> Self {
        let tray = Self {
            main: main.clone(),
            settings,
            runtime,
            icon: RefCell::default(),
            drawn: Cell::default(),
            pictures: RefCell::default(),
            menu_icons: RefCell::default(),
        };
        tray.update();
        if let Some(answer) = tray.icon.borrow().as_ref().map(TrayIcon::first_answer) {
            // Without an answer the window behaves as if there were no icon.
            let _ = tray.runtime.block_on(async { tokio::time::timeout(FIRST_WAIT, answer).await });
        }
        tray.update();
        tray
    }

    /// Follows the settings and the window.
    pub fn update(&self) {
        if !self.settings.get(ENABLED, true) {
            self.icon.take();
            return self.main.set_tray(false);
        }
        let look = self.look();
        let mut icon = self.icon.borrow_mut();
        match &*icon {
            Some(icon) => icon.set_look(look),
            None => {
                let _guard = self.runtime.enter();
                let (new, mut events) = TrayIcon::new(look);
                let main = self.main.clone();
                // This ends with the icon.
                glib::spawn_future_local(async move {
                    while let Some(event) = events.recv().await {
                        react(&main, event);
                    }
                });
                *icon = Some(new);
            }
        }
        self.main.set_tray(icon.as_ref().is_some_and(TrayIcon::is_shown));
    }

    fn look(&self) -> TrayLook {
        let is_dark = gtk4::Settings::default().is_some_and(|settings| settings.is_gtk_application_prefer_dark_theme());
        let name = picture_name(&self.settings.get(STYLE, String::new()), is_dark);
        if self.drawn.replace(name) != name {
            self.pictures.replace(SIZES.iter().filter_map(|size| draw(name, *size)).collect());
        }
        let status = self.main.status();
        TrayLook { pictures: self.pictures.borrow().clone(), tooltip: tooltip(&status), entries: self.entries(&status) }
    }

    fn entries(&self, status: &SessionStatus) -> Vec<TrayEntry> {
        let is_enabled = !self.main.is_locked();
        let entry = |id, label: &str, icon| TrayEntry::Action {
            id,
            label: label.to_owned(),
            is_enabled,
            is_checked: None,
            icon: self.menu_icon(icon),
        };
        let limits = TrayEntry::Action {
            id: "alternative-limits",
            label: tr("MainWindow", "Alternative Speed Limits").into_owned(),
            is_enabled,
            is_checked: Some(status.uses_alternative_limits),
            icon: Vec::new(),
        };
        let session = if status.is_paused {
            entry("resume-session", &tr("MainWindow", "R&esume Session"), "torrent-start")
        } else {
            entry("pause-session", &tr("MainWindow", "Pau&se Session"), "pause-session")
        };
        let is_visible = self.main.window.is_visible();
        let toggle = if is_visible { tr("MainWindow", "Hide") } else { tr("MainWindow", "Show") };
        vec![
            entry("toggle-visibility", &toggle, ""),
            TrayEntry::Separator,
            entry("open", &tr("MainWindow", "&Add Torrent File..."), "list-add"),
            entry("open-links", &tr("MainWindow", "Add Torrent &Link..."), "insert-link"),
            TrayEntry::Separator,
            limits,
            entry("speed-limits", &tr("MainWindow", "Set Global Speed Limits..."), "speedometer"),
            TrayEntry::Separator,
            session,
            TrayEntry::Separator,
            entry("quit", &tr("MainWindow", "E&xit"), "application-exit"),
        ]
    }

    /// Empty if `name` is, or if the user wants no icons in menus.
    fn menu_icon(&self, name: &'static str) -> Vec<u8> {
        if name.is_empty() || !menus::shows_icons() {
            return Vec::new();
        }
        self.menu_icons.borrow_mut().entry(name).or_insert_with(|| draw_for_menu(name).unwrap_or_default()).clone()
    }
}

fn react(main: &MainWindow, event: TrayEvent) {
    let (action, token) = match event {
        TrayEvent::Clicked(token) => ("toggle-visibility", token),
        TrayEvent::Chosen(action, token) => (action, token),
    };
    if let Some(token) = token {
        main.window.set_startup_id(&token);
    }
    main.run(action);
}

fn tooltip(status: &SessionStatus) -> String {
    let speed = |rate: i64| friendly_speed(rate.try_into().ok());
    if status.is_paused {
        return tr("MainWindow", "Paused").into_owned();
    }
    let (download, upload) = (speed(status.payload_download_rate), speed(status.payload_upload_rate));
    let download = fill(&tr_as("MainWindow", "DL speed: %1", "e.g: Download speed: 10 KiB/s"), &[&download]);
    let upload = fill(&tr_as("MainWindow", "UP speed: %1", "e.g: Upload speed: 10 KiB/s"), &[&upload]);
    format!("{download}\n{upload}")
}

fn picture_name(style: &str, is_dark: bool) -> &'static str {
    match (style, is_dark) {
        ("Monochrome", false) => "qbittorrent-tray-light",
        ("Monochrome", true) => "qbittorrent-tray-dark",
        _ => "qbittorrent-tray",
    }
}

fn draw(name: &str, size: i32) -> Option<Picture> {
    let id = if name == "qbittorrent-tray" { name } else { icons::MONOCHROME_TRAY };
    let themed = icons::file(id).and_then(|file| gdk_pixbuf::Pixbuf::from_file_at_scale(file, size, size, true).ok());
    let own = || {
        let path = format!("{}/scalable/actions/{}.svg", icons::RESOURCES, icons::own_name(name));
        gdk_pixbuf::Pixbuf::from_resource_at_scale(&path, size, size, true).ok()
    };
    let picture = themed.or_else(own)?;
    let picture = if picture.has_alpha() { picture } else { picture.add_alpha(false, 0, 0, 0).ok()? };
    let (width, height) = (usize::try_from(picture.width()).ok()?, usize::try_from(picture.height()).ok()?);
    let (bytes, stride) = (picture.read_pixel_bytes(), usize::try_from(picture.rowstride()).ok()?);
    let rows = bytes.chunks(stride).take(height).flat_map(|row| row[..width * 4].as_chunks::<4>().0);
    let argb = rows.flat_map(|[red, green, blue, alpha]| [*alpha, *red, *green, *blue]).collect();
    Some(Picture { width: picture.width(), height: picture.height(), argb })
}

/// The icon that GTK would show, because the desktop draws this menu and does not know the icons of the program.
fn draw_for_menu(name: &str) -> Option<Vec<u8>> {
    let theme = IconTheme::for_display(&gdk::Display::default()?);
    let (direction, flags) = (TextDirection::None, IconLookupFlags::empty());
    let icon = theme.lookup_icon(&icons::name(name), &[], MENU_ICON_SIZE, 1, direction, flags);
    let (data, _) = icon.file()?.load_bytes(gio::Cancellable::NONE).ok()?;
    let data = gio::MemoryInputStream::from_bytes(&data);
    let size = MENU_ICON_SIZE;
    let icon = gdk_pixbuf::Pixbuf::from_stream_at_scale(&data, size, size, true, gio::Cancellable::NONE).ok()?;
    icon.save_to_bufferv("png", &[]).ok()
}

#[cfg(test)]
mod tests {
    use mr_core::SessionStatus;

    use super::{picture_name, tooltip};

    #[test]
    fn the_icon_follows_its_style_and_the_colors() {
        let names = [("Normal", false), ("Normal", true), ("", true), ("Monochrome", false), ("Monochrome", true)]
            .map(|(style, is_dark)| picture_name(style, is_dark));
        let normal = "qbittorrent-tray";
        assert_eq!(names, [normal, normal, normal, "qbittorrent-tray-light", "qbittorrent-tray-dark"]);
    }

    #[test]
    fn the_tooltip_tells_the_speeds() {
        let mut status = SessionStatus { payload_download_rate: 2048, ..SessionStatus::default() };
        assert_eq!(tooltip(&status).replace('\u{a0}', " "), "DL speed: 2.0 KiB/s\nUP speed: 0 B/s");
        status.is_paused = true;
        assert_eq!(tooltip(&status), "Paused");
    }
}
