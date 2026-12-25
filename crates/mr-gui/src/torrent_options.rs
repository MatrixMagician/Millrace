//! Asks for the options of some torrents. Ported from upstream's `torrentoptionsdialog.cpp`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use gtk4::gio::{Menu, MenuItem, SimpleAction, SimpleActionGroup};
use gtk4::glib::{Propagation, Variant, VariantTy};
use gtk4::prelude::*;
use gtk4::{
    CheckButton, Entry, Frame, Grid, Label, MenuButton, Orientation, PolicyType, Scale, ScrolledWindow, SpinButton,
    SpinButtonUpdatePolicy, Window,
};
use mr_config::{SettingsStore, Utf8PathBuf};
use mr_core::{Categories, SessionSettings, TorrentView};
use mr_engine::TorrentFlags;

use crate::compare::natural;
use crate::dialogs::{add_buttons, new_dialog};
use crate::path_field::PathField;
use crate::saved_size::keep_size;
use crate::share_limits::{ChosenLimits, ShareLimitFields};
use crate::texts::tr;
use crate::torrent_offer::has;

const MAX_SPEED: f64 = 2_000_000.0;
/// The torrents have different limits.
const DIFFERENT: f64 = -1.0;

/// What to change. `None` leaves a torrent as it is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TorrentOptions {
    pub auto_tmm: Option<bool>,
    pub save_path: Option<Utf8PathBuf>,
    /// An empty path keeps incomplete files in the save path.
    pub download_path: Option<Utf8PathBuf>,
    pub category: Option<String>,
    /// Bytes per second. 0 means no limit.
    pub upload_limit: Option<i32>,
    pub download_limit: Option<i32>,
    pub share_limits: ChosenLimits,
    pub disables_dht: Option<bool>,
    pub disables_pex: Option<bool>,
    pub disables_lsd: Option<bool>,
    pub sequential: Option<bool>,
    pub first_last: Option<bool>,
}

/// What the dialog shows. `None` stands for torrents that differ.
#[derive(Clone, Debug, Default, PartialEq)]
struct Values {
    auto_tmm: Option<bool>,
    save_path: Utf8PathBuf,
    download_path: Utf8PathBuf,
    uses_download_path: Option<bool>,
    category: Option<String>,
    /// KiB per second.
    upload: i32,
    download: i32,
    share_limits: ChosenLimits,
    disables_dht: Option<bool>,
    disables_pex: Option<bool>,
    disables_lsd: Option<bool>,
    sequential: Option<bool>,
    first_last: Option<bool>,
}

impl Values {
    fn changes(&self, before: &Self) -> TorrentOptions {
        fn changed<T: Clone + PartialEq>(after: &T, before: &T) -> Option<T> {
            (after != before).then(|| after.clone())
        }
        let is_manual = self.auto_tmm == Some(false);
        let speed = |after: i32, before: i32| changed(&after, &before).map(|limit| limit.saturating_mul(1024));
        TorrentOptions {
            auto_tmm: changed(&self.auto_tmm, &before.auto_tmm).flatten(),
            save_path: changed(&self.save_path, &before.save_path).filter(|_| is_manual),
            download_path: match self.uses_download_path.filter(|_| is_manual) {
                Some(true) => changed(&self.download_path, &before.download_path),
                Some(false) => Some(Utf8PathBuf::new()),
                None => None,
            },
            category: changed(&self.category, &before.category).flatten(),
            upload_limit: speed(self.upload, before.upload),
            download_limit: speed(self.download, before.download),
            share_limits: self.share_limits.changes(&before.share_limits),
            disables_dht: changed(&self.disables_dht, &before.disables_dht).flatten(),
            disables_pex: changed(&self.disables_pex, &before.disables_pex).flatten(),
            disables_lsd: changed(&self.disables_lsd, &before.disables_lsd).flatten(),
            sequential: changed(&self.sequential, &before.sequential).flatten(),
            first_last: changed(&self.first_last, &before.first_last).flatten(),
        }
    }
}

struct Inner {
    session: SessionSettings,
    categories: Arc<Categories>,
    auto_tmm: CheckButton,
    paths: gtk4::Box,
    save_path: PathField,
    uses_download_path: CheckButton,
    download_path: PathField,
    category: CategoryField,
    upload: SpinButton,
    download: SpinButton,
    limits: ShareLimitFields,
    disables_dht: CheckButton,
    disables_pex: CheckButton,
    disables_lsd: CheckButton,
    sequential: CheckButton,
    first_last: CheckButton,
    before: RefCell<Values>,
    /// Tells a change by the program from a click.
    is_showing: Cell<bool>,
}

/// Stands for the categories of torrents that have different ones.
fn current_categories() -> String {
    format!("--{}--", tr("TorrentOptionsDialog", "Currently used categories"))
}

/// The value that all torrents have.
fn shared<T: PartialEq>(torrents: &[Arc<TorrentView>], value: impl Fn(&TorrentView) -> T) -> Option<T> {
    let (first, others) = torrents.split_first()?;
    let first = value(first);
    others.iter().all(|torrent| value(torrent) == first).then_some(first)
}

pub fn ask_for_options(
    parent: &Window,
    settings: &Arc<SettingsStore>,
    session: SessionSettings,
    categories: Arc<Categories>,
    torrents: &[Arc<TorrentView>],
    on_accept: impl Fn(TorrentOptions) + 'static,
) {
    let (window, outer) = new_dialog(parent, &tr("TorrentOptionsDialog", "Torrent Options"));
    let content = gtk4::Box::new(Orientation::Vertical, 6);
    let scrolled = ScrolledWindow::builder()
        .child(&content)
        .hscrollbar_policy(PolicyType::Never)
        .propagate_natural_height(true)
        .propagate_natural_width(true)
        .vexpand(true);
    outer.append(&scrolled.build());

    let auto_tmm = check(
        &tr("TorrentOptionsDialog", "Automatic Torrent Management"),
        shared(torrents, |torrent| torrent.is_auto_tmm),
    );
    auto_tmm.set_tooltip_text(Some(
        &tr("TorrentOptionsDialog", "Automatic mode means that various torrent properties (e.g. save path) will be decided by the associated category"),
    ));
    content.append(&auto_tmm);

    let paths = gtk4::Box::new(Orientation::Vertical, 6);
    let (save_path, download_path) = (
        PathField::new(&tr("TorrentOptionsDialog", "Choose save path")),
        PathField::new(&tr("TorrentOptionsDialog", "Choose save path")),
    );
    let common_path = |field: &PathField, path: Option<Utf8PathBuf>| {
        field.entry.set_text(path.unwrap_or_default().as_str());
    };
    common_path(&save_path, shared(torrents, |torrent| torrent.save_path.clone()));
    let common_download_path = shared(torrents, |torrent| torrent.download_path.clone());
    let uses_download_path = check(
        &tr("TorrentOptionsDialog", "Use another path for incomplete torrent"),
        common_download_path.as_ref().map(|path| !path.as_str().is_empty()),
    );
    common_path(&download_path, common_download_path);
    paths.append(&save_path.widget);
    paths.append(&uses_download_path);
    paths.append(&download_path.widget);
    content.append(&group(&tr("TorrentOptionsDialog", "Save at"), &paths));

    let category = CategoryField::new(&categories, shared(torrents, |torrent| torrent.category.clone()));
    let row = gtk4::Box::new(Orientation::Horizontal, 6);
    row.append(&Label::new(Some(&tr("TorrentOptionsDialog", "Category:"))));
    row.append(&category.widget);
    content.append(&row);

    let speeds = Grid::builder().row_spacing(6).column_spacing(6).build();
    let (global_download, global_upload) = session.speed_limits(session.uses_alternative_limits());
    let kib = |limit: i32| f64::from(limit.max(0) / 1024);
    let speed = |row, label: &str, global, limit: fn(&TorrentView) -> i32| {
        let first = torrents.first().map_or(0.0, |torrent| kib(limit(torrent)));
        let is_shared = shared(torrents, |torrent| limit(torrent).max(0)).is_some();
        speed_field(&speeds, row, label, first, is_shared, kib(global))
    };
    let upload = speed(0, &tr("TorrentOptionsDialog", "Upload:"), global_upload, |torrent| torrent.upload_limit);
    let download =
        speed(1, &tr("TorrentOptionsDialog", "Download:"), global_download, |torrent| torrent.download_limit);
    speeds.attach(
        &Label::new(Some(&tr("TorrentOptionsDialog", "These will not exceed the global limits"))),
        0,
        2,
        4,
        1,
    );
    content.append(&group(&tr("TorrentOptionsDialog", "Torrent Speed Limits"), &speeds));

    let limits = ShareLimitFields::new();
    limits.set_shared(torrents.iter().map(|torrent| torrent.share_limits));
    content.append(&group(&tr("TorrentOptionsDialog", "Torrent Share Limits"), &limits.widget));

    let is_private = |torrent: &TorrentView| torrent.metadata.as_ref().is_some_and(|metadata| metadata.is_private);
    let are_private = torrents.iter().all(|torrent| is_private(torrent));
    let disables = |label: &str, flag| {
        let state = if are_private { Some(true) } else { shared(torrents, |torrent| has(torrent, flag)) };
        let check = check(label, state);
        check.set_sensitive(!are_private);
        check.set_tooltip_text(Some(&tr("TorrentOptionsDialog", "Not applicable to private torrents")));
        check
    };
    let disables_dht = disables(&tr("TorrentOptionsDialog", "Disable DHT for this torrent"), TorrentFlags::DISABLE_DHT);
    let disables_pex = disables(&tr("TorrentOptionsDialog", "Disable PeX for this torrent"), TorrentFlags::DISABLE_PEX);
    let disables_lsd = disables(&tr("TorrentOptionsDialog", "Disable LSD for this torrent"), TorrentFlags::DISABLE_LSD);
    let is_sequential = shared(torrents, |torrent| has(torrent, TorrentFlags::SEQUENTIAL_DOWNLOAD));
    let sequential = check(&tr("TorrentOptionsDialog", "Download in sequential order"), is_sequential);
    let first_last = shared(torrents, |torrent| torrent.has_first_last_piece_priority);
    let first_last = check(&tr("TorrentOptionsDialog", "Download first and last pieces first"), first_last);
    let flags = Grid::builder().row_spacing(6).column_spacing(24).build();
    for (check, column, row) in
        [(&disables_dht, 0, 0), (&sequential, 1, 0), (&disables_pex, 0, 1), (&first_last, 1, 1), (&disables_lsd, 0, 2)]
    {
        flags.attach(check, column, row, 1, 1);
    }
    content.append(&flags);
    let (_, accept) = add_buttons(&window, &outer, "OK");
    window.set_default_widget(Some(&accept));

    let inner = Rc::new(Inner {
        session,
        categories,
        auto_tmm,
        paths,
        save_path,
        uses_download_path,
        download_path,
        category,
        upload,
        download,
        limits,
        disables_dht,
        disables_pex,
        disables_lsd,
        sequential,
        first_last,
        before: RefCell::default(),
        is_showing: Cell::default(),
    });
    inner.before.replace(inner.values());
    inner.show_paths();
    inner.show_defaults();

    let weak = Rc::downgrade(&inner);
    inner.auto_tmm.connect_toggled(move |_| {
        weak.upgrade().inspect(|inner| inner.show_paths());
    });
    let weak = Rc::downgrade(&inner);
    inner.uses_download_path.connect_toggled(move |_| {
        weak.upgrade().filter(|inner| !inner.is_showing.get()).inspect(|inner| inner.show_download_path());
    });
    let weak = Rc::downgrade(&inner);
    inner.category.on_change(move || {
        let Some(inner) = weak.upgrade() else { return };
        if state(&inner.auto_tmm) == Some(true) {
            inner.show_paths();
        }
        inner.show_defaults();
    });
    let (alive, asking) = (RefCell::new(Some(Rc::clone(&inner))), window.downgrade());
    accept.connect_clicked(move |_| {
        on_accept(inner.values().changes(&inner.before.borrow()));
        asking.upgrade().inspect(Window::close);
    });
    window.connect_destroy(move |_| drop(alive.take()));
    keep_size(&window, settings, "TorrentOptionsDialog", (-1, -1));
    window.present();
}

impl Inner {
    fn values(&self) -> Values {
        let speed = |field: &SpinButton| {
            // Takes over a number that is still being typed.
            field.update();
            field.value_as_int()
        };
        Values {
            auto_tmm: state(&self.auto_tmm),
            save_path: self.save_path.path(),
            download_path: self.download_path.path(),
            uses_download_path: state(&self.uses_download_path),
            category: self.category.name(),
            upload: speed(&self.upload),
            download: speed(&self.download),
            share_limits: self.limits.chosen(),
            disables_dht: state(&self.disables_dht),
            disables_pex: state(&self.disables_pex),
            disables_lsd: state(&self.disables_lsd),
            sequential: state(&self.sequential),
            first_last: state(&self.first_last),
        }
    }

    fn show_paths(&self) {
        let (save, download, uses_download) = match (state(&self.auto_tmm), self.category.name()) {
            (Some(false), _) => {
                let before = self.before.borrow();
                (before.save_path.clone(), before.download_path.clone(), before.uses_download_path)
            }
            (Some(true), Some(name)) => {
                let defaults = self.session.default_paths();
                let download = self.categories.download_path(&name, &defaults);
                let uses_download = Some(download.is_some());
                (self.categories.save_path(&name, &defaults), download.unwrap_or_default(), uses_download)
            }
            _ => Default::default(),
        };
        self.is_showing.set(true);
        self.save_path.entry.set_text(save.as_str());
        self.download_path.entry.set_text(download.as_str());
        set_state(&self.uses_download_path, uses_download);
        self.is_showing.set(false);
        self.paths.set_sensitive(state(&self.auto_tmm) == Some(false));
        self.show_download_path();
    }

    fn show_download_path(&self) {
        let is_used = state(&self.uses_download_path) == Some(true);
        self.download_path.widget.set_sensitive(is_used);
        if is_used && self.download_path.path().as_str().is_empty() {
            self.download_path.entry.set_text(self.session.default_paths().download.as_str());
        }
    }

    fn show_defaults(&self) {
        let limits = self.category.name().map(|name| {
            let limits = self.categories.share_limits(&name, self.session.share_limits());
            (limits, !name.is_empty())
        });
        let (limits, are_from_category) = limits.unwrap_or_default();
        self.limits.set_defaults(limits, are_from_category);
    }
}

fn group(title: &str, child: &impl IsA<gtk4::Widget>) -> Frame {
    child.set_margin_top(6);
    child.set_margin_bottom(6);
    child.set_margin_start(6);
    child.set_margin_end(6);
    Frame::builder().label(title).child(child).build()
}

fn state(check: &CheckButton) -> Option<bool> {
    (!check.is_inconsistent()).then(|| check.is_active())
}

fn set_state(check: &CheckButton, state: Option<bool>) {
    check.set_active(state == Some(true));
    check.set_inconsistent(state.is_none());
}

fn check(label: &str, state: Option<bool>) -> CheckButton {
    let check = CheckButton::with_label(label);
    set_state(&check, state);
    check.connect_toggled(|check| check.set_inconsistent(false));
    check
}

/// A slider and a number for the same limit. All values are in KiB per second.
fn speed_field(grid: &Grid, row: i32, label: &str, first: f64, is_shared: bool, global: f64) -> SpinButton {
    let max = if global > 0.0 { global } else { 10_000.0 }.max(first);
    let slider = Scale::with_range(Orientation::Horizontal, 0.0, max, 1.0);
    slider.set_hexpand(true);
    slider.set_value(if is_shared { first } else { (max / 2.0).floor() });
    let number = SpinButton::with_range(if is_shared { 0.0 } else { DIFFERENT }, MAX_SPEED, 1.0);
    number.set_value(if is_shared { first } else { DIFFERENT });
    // For the signs below. Other text brings the last value back.
    number.set_numeric(false);
    number.set_update_policy(SpinButtonUpdatePolicy::IfValid);

    let show = |number: &SpinButton| {
        let text = match number.value() {
            DIFFERENT => "≠".to_owned(),
            0.0 => "∞".to_owned(),
            value => format!("{value:.0}"),
        };
        if number.text() != text {
            number.set_text(&text);
        }
    };
    show(&number);
    number.connect_output(move |number| {
        show(number);
        Propagation::Stop
    });
    number.connect_input(|number| match number.text().trim() {
        "≠" => Some(Ok(DIFFERENT)),
        "∞" => Some(Ok(0.0)),
        _ => None,
    });
    let moved = number.downgrade();
    slider.connect_value_changed(move |slider| {
        moved.upgrade().inspect(|number| number.set_value(slider.value()));
    });
    let typed = slider.downgrade();
    number.connect_value_changed(move |number| {
        if number.value() < 0.0 {
            return;
        }
        if number.range().0 < 0.0 {
            number.set_range(0.0, MAX_SPEED);
        }
        if let Some(slider) = typed.upgrade() {
            let adjustment = slider.adjustment();
            adjustment.set_upper(adjustment.upper().max(number.value()));
            slider.set_value(number.value());
        }
    });
    grid.attach(&Label::builder().label(label).xalign(0.0).build(), 0, row, 1, 1);
    grid.attach(&slider, 1, row, 1, 1);
    grid.attach(&number, 2, row, 1, 1);
    grid.attach(&Label::new(Some(tr("TorrentOptionsDialog", " KiB/s").trim_start())), 3, row, 1, 1);
    number
}

/// Takes a known category or the name of a new one.
struct CategoryField {
    widget: gtk4::Box,
    entry: Entry,
    actions: SimpleActionGroup,
    /// Whether an empty field leaves the torrents in their different categories.
    keeps: Rc<Cell<bool>>,
}

impl CategoryField {
    /// `current` is `None` if the torrents have different ones.
    fn new(categories: &Categories, current: Option<String>) -> Self {
        let mut names: Vec<_> = categories.iter().map(|(name, _)| name.as_str()).collect();
        names.sort_by(|left, right| natural(left, right).then_with(|| left.cmp(right)));
        let menu = Menu::new();
        if current.is_none() {
            menu.append(Some(&current_categories()), Some("category.keep"));
        }
        let uncategorized = tr("CategoryFilterModel", "Uncategorized");
        for (label, name) in [(&*uncategorized, "")].into_iter().chain(names.into_iter().map(|name| (name, name))) {
            let item = MenuItem::new(Some(&label.replace('_', "__")), None);
            item.set_action_and_target_value(Some("category.pick"), Some(&name.to_variant()));
            menu.append_item(&item);
        }
        let entry = Entry::builder().hexpand(true).activates_default(true).build();
        entry.set_placeholder_text(current.is_none().then(current_categories).as_deref());
        entry.set_text(current.as_deref().unwrap_or_default());
        let widget = gtk4::Box::new(Orientation::Horizontal, 4);
        widget.append(&entry);
        widget.append(&MenuButton::builder().menu_model(&menu).build());
        let actions = SimpleActionGroup::new();
        widget.insert_action_group("category", Some(&actions));
        Self { widget, entry, actions, keeps: Rc::new(Cell::new(current.is_none())) }
    }

    fn on_change(&self, on_change: impl Fn() + 'static) {
        let on_change = Rc::new(on_change);
        for (action, keeps) in
            [(SimpleAction::new("keep", None), true), (SimpleAction::new("pick", Some(VariantTy::STRING)), false)]
        {
            let (entry, state, on_change) = (self.entry.downgrade(), Rc::clone(&self.keeps), Rc::clone(&on_change));
            action.connect_activate(move |_, name| {
                let Some(entry) = entry.upgrade() else { return };
                state.set(keeps);
                entry.set_placeholder_text(keeps.then(current_categories).as_deref());
                entry.set_text(name.and_then(Variant::str).unwrap_or_default());
                // The text may be empty as before.
                on_change();
            });
            self.actions.add_action(&action);
        }
        self.entry.connect_changed(move |_| on_change());
    }

    fn name(&self) -> Option<String> {
        let name = self.entry.text();
        (!name.is_empty() || !self.keeps.get()).then(|| name.into())
    }
}

#[cfg(test)]
mod tests {
    use super::{TorrentOptions, Values};

    #[test]
    fn only_changes_count() {
        let before = Values {
            auto_tmm: Some(false),
            save_path: "/a".into(),
            uses_download_path: None,
            category: None,
            upload: -1,
            download: 5,
            sequential: Some(true),
            ..Values::default()
        };
        assert_eq!(before.changes(&before), TorrentOptions::default());

        let after = Values {
            save_path: "/b".into(),
            uses_download_path: Some(true),
            download_path: "/c".into(),
            category: Some(String::new()),
            upload: 0,
            download: 7,
            sequential: Some(false),
            disables_dht: Some(true),
            ..before.clone()
        };
        let expected = TorrentOptions {
            save_path: Some("/b".into()),
            download_path: Some("/c".into()),
            category: Some(String::new()),
            upload_limit: Some(0),
            download_limit: Some(7168),
            sequential: Some(false),
            disables_dht: Some(true),
            ..TorrentOptions::default()
        };
        assert_eq!(after.changes(&before), expected);

        // The paths follow the category.
        let automatic = Values { auto_tmm: Some(true), ..after };
        let changes = automatic.changes(&before);
        assert_eq!((changes.auto_tmm, changes.save_path, changes.download_path), (Some(true), None, None));
        let manual = Values { uses_download_path: Some(false), ..before.clone() };
        assert_eq!(manual.changes(&before).download_path, Some("".into()));
    }
}
