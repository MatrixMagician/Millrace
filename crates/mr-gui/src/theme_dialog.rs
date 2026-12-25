//! Changes single colors and icons of the program. Ported from upstream's `uithemedialog.cpp`.

use std::cell::RefCell;
use std::io::ErrorKind;
use std::rc::Rc;
use std::sync::Arc;
use std::{fs, io};

use gtk4::gdk::{self, RGBA};
use gtk4::gio::{File, Menu, SimpleAction, SimpleActionGroup};
use gtk4::prelude::*;
use gtk4::{
    Align, ColorDialog, DrawingArea, FileDialog, Frame, GestureClick, Grid, Image, Label, Notebook, PolicyType,
    ScrolledWindow, Widget, Window, glib,
};
use mr_config::{SettingsStore, Utf8Path, Utf8PathBuf, write_atomic};
use mr_core::{CoreHandle, LogKind};
use serde_json::{Map, Value};

use crate::context_menu::pop_up;
use crate::dialogs::{add_buttons, new_dialog};
use crate::icons;
use crate::path_field::filters;
use crate::saved_size::keep_size;
use crate::texts::{fill, tr};
use crate::theme::{COLORS, CONFIG_FILE, Mode, Theme, default_color, icon_folder, own_folder};
use crate::trackers_tab::warn;

/// The icons that the user can change, in the order of their names. From upstream's `uithemecommon.h`.
const ICONS: [&str; 90] = [
    "application-exit",
    "application-rss",
    "application-url",
    "browser-cookies",
    "chart-line",
    "checked-completed",
    "configure",
    "connected",
    "dialog-warning",
    "directory",
    "disconnected",
    "download",
    "downloading",
    "edit-clear",
    "edit-copy",
    "edit-find",
    "edit-rename",
    "error",
    "fileicon",
    "filter-active",
    "filter-all",
    "filter-inactive",
    "filter-stalled",
    "firewalled",
    "folder-documents",
    "folder-new",
    "folder-remote",
    "force-recheck",
    "go-bottom",
    "go-down",
    "go-top",
    "go-up",
    "hash",
    "help-about",
    "help-contents",
    "insert-link",
    "ip-blocked",
    "list-add",
    "list-remove",
    "loading",
    "mail-inbox",
    "name",
    "network-connect",
    "network-server",
    "object-locked",
    "pause-session",
    "paused",
    "peers",
    "peers-add",
    "peers-remove",
    "plugins",
    "preferences-advanced",
    "preferences-bittorrent",
    "preferences-desktop",
    "preferences-webui",
    "qbittorrent-tray",
    "qbittorrent-tray-mono",
    "queued",
    "ratio",
    "reannounce",
    "rss_read_article",
    "rss_unread_article",
    "security-high",
    "security-low",
    "set-location",
    "slow",
    "slow_off",
    "speedometer",
    "stalledDL",
    "stalledUP",
    "stopped",
    "system-log-out",
    "tags",
    "task-complete",
    "task-reject",
    "torrent-creator",
    "torrent-magnet",
    "torrent-start",
    "torrent-start-forced",
    "torrent-stop",
    "tracker-error",
    "tracker-warning",
    "trackerless",
    "trackers",
    "upload",
    "view-categories",
    "view-preview",
    "view-refresh",
    "view-statistics",
    "wallet-open",
];
const MODES: [Mode; 2] = [Mode::Light, Mode::Dark];

/// Shows a value, or that there is none.
type Show<T> = Box<dyn Fn(Option<&T>)>;

/// A color or an icon that a double click or the menu changes.
struct Swatch<T> {
    widget: Frame,
    default: Option<T>,
    current: RefCell<Option<T>>,
    show: Show<T>,
}

impl<T: Clone + 'static> Swatch<T> {
    /// `edit` and `reset` are the titles in the menu. `choose` lets the user choose.
    fn new(
        content: &impl IsA<Widget>,
        (current, default): (Option<T>, Option<T>),
        show: impl Fn(Option<&T>) + 'static,
        (edit, reset): (&str, &str),
        choose: fn(Rc<Self>),
    ) -> Rc<Self> {
        let widget = Frame::builder().child(content).valign(Align::Center).build();
        show(current.as_ref());
        let swatch = Rc::new(Self { widget, default, current: RefCell::new(current), show: Box::new(show) });

        let actions = SimpleActionGroup::new();
        for (name, run) in [("edit", choose), ("reset", |swatch: Rc<Self>| swatch.set(swatch.default.clone()))] {
            let (action, weak) = (SimpleAction::new(name, None), Rc::downgrade(&swatch));
            action.connect_activate(move |_, _| {
                weak.upgrade().map(run);
            });
            actions.add_action(&action);
        }
        swatch.widget.insert_action_group("swatch", Some(&actions));
        let menu = Menu::new();
        menu.append(Some(edit), Some("swatch.edit"));
        menu.append(Some(reset), Some("swatch.reset"));
        let right = GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        right.connect_pressed(move |click, _, x, y| {
            click.widget().inspect(|widget| pop_up(&menu, widget, widget, x, y));
        });
        swatch.widget.add_controller(right);
        let (left, weak) = (GestureClick::builder().button(gdk::BUTTON_PRIMARY).build(), Rc::downgrade(&swatch));
        left.connect_pressed(move |_, count, _, _| {
            weak.upgrade().filter(|_| count == 2).map(choose);
        });
        swatch.widget.add_controller(left);
        swatch
    }

    fn set(&self, value: Option<T>) {
        (self.show)(value.as_ref());
        self.current.replace(value);
    }

    fn window(&self) -> Option<Window> {
        self.widget.root().and_downcast()
    }
}

fn color_swatch(id: &str, theme: &Theme, mode: Mode) -> Rc<Swatch<RGBA>> {
    let content = gtk4::Box::builder().width_request(64).height_request(20).build();
    let label = Label::builder().label(tr("ColorWidget", "System")).hexpand(true).build();
    let area = DrawingArea::builder().hexpand(true).build();
    content.append(&label);
    content.append(&area);
    let show = move |color: Option<&RGBA>| {
        label.set_visible(color.is_none());
        area.set_visible(color.is_some());
        if let Some(color) = color.copied() {
            area.set_draw_func(move |_, context, _, _| {
                context.set_source_rgb(color.red().into(), color.green().into(), color.blue().into());
                // An error stays in the context, which goes away after this.
                let _ = context.paint();
            });
        }
    };
    let titles = (&*tr("ColorWidget", "Edit..."), &*tr("ColorWidget", "Reset"));
    Swatch::new(&content, (theme.own_color(id, mode), default_color(id, mode)), show, titles, choose_color)
}

fn choose_color(swatch: Rc<Swatch<RGBA>>) {
    let dialog = ColorDialog::builder().title("Select Color").modal(true).with_alpha(false).build();
    let (window, current) = (swatch.window(), *swatch.current.borrow());
    glib::spawn_future_local(async move {
        // An error means that the user chose nothing.
        if let Ok(color) = dialog.choose_rgba_future(window.as_ref(), current.as_ref()).await {
            swatch.set(Some(color));
        }
    });
}

/// Without a file it is the icon of the program.
fn icon_swatch(id: &'static str, theme: &Theme, mode: Mode) -> Rc<Swatch<Utf8PathBuf>> {
    let image = Image::builder().pixel_size(16).width_request(24).height_request(24).build();
    let shown = image.clone();
    let show = move |file: Option<&Utf8PathBuf>| match file {
        Some(file) => shown.set_from_file(Some(file)),
        // The program has one for each background instead, so there is nothing to show.
        None if id == icons::MONOCHROME_TRAY => shown.clear(),
        None => shown.set_icon_name(Some(&icons::own_name(id))),
    };
    let titles = (&*tr("IconWidget", "Browse..."), &*tr("IconWidget", "Reset"));
    Swatch::new(&image, (theme.own_icon(id, mode), None), show, titles, choose_icon)
}

fn choose_icon(swatch: Rc<Swatch<Utf8PathBuf>>) {
    let kind = format!("{} (*.svg *.png)", tr("IconWidget", "Supported image files"));
    let kinds = filters(&[(&kind, &["*.svg", "*.png"])]);
    let dialog = FileDialog::builder().title(tr("IconWidget", "Select icon")).modal(true).filters(&kinds).build();
    dialog.set_initial_folder(Some(&File::for_path(glib::home_dir())));
    let window = swatch.window();
    glib::spawn_future_local(async move {
        // An error means that the user chose nothing.
        let Ok(chosen) = dialog.open_future(window.as_ref()).await else { return };
        if let Some(path) = chosen.path().and_then(|path| Utf8PathBuf::try_from(path).ok()) {
            swatch.set(Some(path));
        }
    });
}

/// A page with a line for each name.
fn page(title: &str, note: Option<&str>) -> (ScrolledWindow, Grid) {
    let grid = Grid::builder().row_spacing(6).column_spacing(15).build();
    for (column, title) in (0..).zip([title, &tr("UIThemeDialog", "Light Mode"), &tr("UIThemeDialog", "Dark Mode")]) {
        let label = Label::builder().label(title).css_classes(["heading"]).hexpand(column == 0).build();
        label.set_xalign(if column == 0 { 0.0 } else { 0.5 });
        grid.attach(&label, column, 0, 1, 1);
    }
    let content = gtk4::Box::builder().orientation(gtk4::Orientation::Vertical).spacing(12).build();
    content.set_margin_top(6);
    content.set_margin_bottom(6);
    content.set_margin_start(6);
    // The bar for scrolling would cover the last column.
    content.set_margin_end(18);
    if let Some(note) = note {
        content.append(&Label::builder().label(note).wrap(true).xalign(0.0).build());
    }
    content.append(&grid);
    let page = ScrolledWindow::builder().child(&content).hscrollbar_policy(PolicyType::Never).vexpand(true).build();
    (page, grid)
}

fn add_lines<T: 'static>(
    grid: &Grid,
    ids: impl Iterator<Item = &'static str>,
    new: impl Fn(&'static str, Mode) -> Rc<Swatch<T>>,
) -> Vec<(&'static str, Mode, Rc<Swatch<T>>)> {
    let mut swatches = Vec::new();
    for (line, id) in (1..).zip(ids) {
        grid.attach(&Label::builder().label(id).xalign(0.0).build(), 0, line, 1, 1);
        for (column, mode) in (1..).zip(MODES) {
            let swatch = new(id, mode);
            grid.attach(&swatch.widget, column, line, 1, 1);
            swatches.push((id, mode, swatch));
        }
    }
    swatches
}

/// The changes show after a restart, as the options say.
pub fn customize_theme(parent: &Window, settings: &Arc<SettingsStore>, core: CoreHandle) {
    let (window, content) = new_dialog(parent, &tr("UIThemeDialog", "UI Theme Configuration"));
    keep_size(&window, settings, "UIThemeDialog", (560, 560));
    let (theme, warnings) = Theme::load(settings.folder(), None);
    for warning in warnings {
        core.log().add(LogKind::Warning, warning);
    }
    let note = &tr("UIThemeDialog", "Note that some custom colors may not be applied in some desktop environments.");
    let ((colors_page, colors), (icons_page, icons)) =
        (page(&tr("UIThemeDialog", "Color ID"), Some(note)), page(&tr("UIThemeDialog", "Icon ID"), None));
    let colors = add_lines(&colors, COLORS.iter().map(|(id, _)| *id), |id, mode| color_swatch(id, &theme, mode));
    let icons = add_lines(&icons, ICONS.into_iter(), |id, mode| icon_swatch(id, &theme, mode));
    let pages = Notebook::builder().vexpand(true).build();
    pages.append_page(&colors_page, Some(&Label::new(Some(&tr("UIThemeDialog", "Colors")))));
    pages.append_page(&icons_page, Some(&Label::new(Some(&tr("UIThemeDialog", "Icons")))));
    content.append(&pages);

    let (_, accept) = add_buttons(&window, &content, "OK");
    let (closed, parent) = (window.downgrade(), parent.downgrade());
    let folder = own_folder(settings.folder());
    accept.connect_clicked(move |_| {
        let colors = colors.iter().map(|(id, mode, swatch)| (*id, *mode, *swatch.current.borrow()));
        let mut errors: Vec<_> = save_colors(&folder, colors).err().into_iter().collect();
        let changed = icons.iter().map(|(id, mode, swatch)| (*id, *mode, swatch.current.borrow().clone()));
        errors.extend(save_icons(&folder, changed.filter(|(id, mode, file)| *file != theme.own_icon(id, *mode))));
        closed.upgrade().inspect(Window::close);
        if !errors.is_empty() {
            let text = &tr(
                "UIThemeDialog",
                "The UI Theme changes could not be fully applied. The details can be found in the Log.",
            );
            parent.upgrade().inspect(|parent| warn(parent, &tr("UIThemeDialog", "UI Theme Configuration."), text));
        }
        for error in errors {
            core.log().add(LogKind::Warning, error);
        }
    });
    window.present();
}

fn hex(color: RGBA) -> String {
    let [red, green, blue] = [color.red(), color.green(), color.blue()].map(|part| (part * 255.0).round() as u8);
    format!("#{red:02x}{green:02x}{blue:02x}")
}

/// Writes only the colors that differ from those of the program.
fn save_colors(
    folder: &Utf8Path,
    colors: impl Iterator<Item = (&'static str, Mode, Option<RGBA>)>,
) -> Result<(), String> {
    let (mut light, mut dark) = (Map::new(), Map::new());
    for (id, mode, color) in colors {
        let color = color.map(hex);
        if let Some(color) = color.filter(|color| default_color(id, mode).map(hex).as_ref() != Some(color)) {
            let changed = if mode == Mode::Light { &mut light } else { &mut dark };
            changed.insert(id.to_owned(), color.into());
        }
    }
    let mut config = Map::from_iter([("version".to_owned(), Value::from(2))]);
    for (key, colors) in [("colors.light", light), ("colors.dark", dark)] {
        if !colors.is_empty() {
            config.insert(key.to_owned(), colors.into());
        }
    }
    let text = format!("{:#}\n", Value::from(config));
    let saved = fs::create_dir_all(folder).and_then(|()| write_atomic(&folder.join(CONFIG_FILE), text.as_bytes()));
    saved.map_err(|error| {
        fill(&tr("UIThemeDialog", "Couldn't save UI Theme configuration. Reason: %1"), &[&error.to_string()])
    })
}

/// Puts the files in the folder of the user. An icon without a file is that of the program again. Returns the errors.
fn save_icons(
    folder: &Utf8Path,
    icons: impl Iterator<Item = (&'static str, Mode, Option<Utf8PathBuf>)>,
) -> Vec<String> {
    // All are read first, because one can be the file that another one is about to replace.
    let icons: Vec<_> = icons.map(|(id, mode, file)| (id, mode, file.map(|file| (fs::read(&file), file)))).collect();
    let mut errors = Vec::new();
    for (id, mode, file) in icons {
        let place = folder.join(icon_folder(mode));
        let new = match file {
            None => None,
            Some((data, file)) => {
                let target = place.join(format!("{id}.{}", file.extension().unwrap_or_default()));
                match data {
                    Ok(data) => Some((data, file, target)),
                    // The old icon stays.
                    Err(error) => {
                        errors.push(copy_error(&file, &target, &error));
                        continue;
                    }
                }
            }
        };
        let old = ["svg", "png"].map(|kind| place.join(format!("{id}.{kind}")));
        let failed =
            old.iter().find(|old| fs::remove_file(old).is_err_and(|error| error.kind() != ErrorKind::NotFound));
        if let Some(failed) = failed {
            errors.push(fill(&tr("UIThemeDialog", "Couldn't remove icon file. File: %1."), &[failed.as_str()]));
            continue;
        }
        if let Some((data, file, target)) = new
            && let Err(error) = fs::create_dir_all(&place).and_then(|()| fs::write(&target, data))
        {
            errors.push(copy_error(&file, &target, &error));
        }
    }
    errors
}

fn copy_error(file: &Utf8Path, target: &Utf8Path, error: &io::Error) -> String {
    let text = tr("UIThemeDialog", "Couldn't copy icon file. Source: %1. Destination: %2.");
    // Upstream does not tell the reason.
    format!("{} {error}", fill(&text, &[file.as_str(), target.as_str()]))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use mr_config::Utf8PathBuf;

    use super::{ICONS, save_icons};
    use crate::theme::Mode;

    #[test]
    fn icons_can_change_places() {
        assert!(ICONS.is_sorted());
        let guard = tempfile::tempdir().unwrap();
        let folder = Utf8PathBuf::try_from(guard.path().to_owned()).unwrap();
        let light = folder.join("icons/light");
        fs::create_dir_all(&light).unwrap();
        fs::write(light.join("slow.svg"), "slow").unwrap();
        fs::write(light.join("upload.png"), "upload").unwrap();
        let changes = [
            ("slow", Mode::Light, Some(light.join("upload.png"))),
            ("upload", Mode::Light, Some(light.join("slow.svg"))),
            ("tags", Mode::Dark, Some(light.join("missing.svg"))),
        ];
        let errors = save_icons(&folder, changes.into_iter());
        assert!(matches!(&errors[..], [error] if error.contains("missing.svg")), "{errors:?}");
        let read = |name: &str| fs::read_to_string(light.join(name)).ok();
        assert_eq!([read("slow.png"), read("upload.svg")], [Some("upload".to_owned()), Some("slow".to_owned())]);
        assert_eq!([read("slow.svg"), read("upload.png")], [None, None]);
        assert!(save_icons(&folder, [("slow", Mode::Light, None)].into_iter()).is_empty());
        assert_eq!(read("slow.png"), None);
    }
}
