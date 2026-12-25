//! The options that a torrent gets when it is added. Ported from upstream's `addtorrentparamswidget.cpp`.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use gtk4::{Button, CheckButton, DropDown, Entry, Grid, Label, Orientation, StringList, Window};
use mr_config::{SettingsStore, clean_path};
use mr_core::{AddOptions, Categories, ContentLayout, DownloadPathOption, SessionSettings, StopCondition, Tag};

use crate::add_dialog::{check, framed, offered_categories, row};
use crate::dialogs::choose_tags;
use crate::path_field::PathField;
use crate::share_limits::ShareLimitFields;
use crate::texts::tr;

const MODES: [Option<bool>; 3] = [None, Some(false), Some(true)];
const ANSWERS: [Option<bool>; 3] = [None, Some(true), Some(false)];
const LAYOUTS: [Option<ContentLayout>; 4] =
    [None, Some(ContentLayout::Original), Some(ContentLayout::Subfolder), Some(ContentLayout::NoSubfolder)];
const CONDITIONS: [Option<StopCondition>; 4] =
    [None, Some(StopCondition::None), Some(StopCondition::MetadataReceived), Some(StopCondition::FilesChecked)];

/// What the user chose while the paths did not follow the category.
#[derive(Clone, Default)]
struct ManualPaths {
    save: String,
    uses_download: Option<bool>,
    download: String,
}

pub struct AddOptionsForm {
    pub widget: gtk4::Box,
    inner: Rc<Inner>,
}

struct Inner {
    settings: Arc<SettingsStore>,
    session: SessionSettings,
    categories: Arc<Categories>,
    known_tags: Arc<BTreeSet<Tag>>,
    /// Has the options that the form does not show.
    given: RefCell<AddOptions>,
    offered: RefCell<Vec<String>>,
    tags: RefCell<BTreeSet<Tag>>,
    manual: RefCell<ManualPaths>,
    /// True while the program changes the fields, and not the user.
    is_filling: Cell<bool>,
    mode: DropDown,
    note: Label,
    paths: gtk4::Box,
    save_path: PathField,
    uses_download_path: DropDown,
    download_path: PathField,
    category: DropDown,
    tags_text: Entry,
    starts: DropDown,
    layout: DropDown,
    condition: DropDown,
    to_queue_top: DropDown,
    seed_mode: CheckButton,
    limits: ShareLimitFields,
}

fn choose<T: PartialEq>(field: &DropDown, offered: &[Option<T>], value: Option<T>) {
    let index = offered.iter().position(|known| *known == value).unwrap_or(0);
    field.set_selected(u32::try_from(index).unwrap_or(0));
}

fn chosen<T: Copy>(field: &DropDown, offered: &[Option<T>]) -> Option<T> {
    offered.get(field.selected() as usize).copied().flatten()
}

/// The text of upstream is HTML, but has nothing in it but paragraphs.
fn paragraphs(html: &str) -> String {
    html.replace("</p><p>", "\n\n").replace("<p>", "").replace("</p>", "")
}

impl AddOptionsForm {
    pub fn new(
        settings: Arc<SettingsStore>,
        session: SessionSettings,
        categories: Arc<Categories>,
        known_tags: Arc<BTreeSet<Tag>>,
    ) -> Self {
        let label = |text: &str| Label::builder().label(text).xalign(0.0).build();
        let answers = || {
            DropDown::from_strings(&[
                &tr("AddTorrentParamsWidget", "Default"),
                &tr("AddTorrentParamsWidget", "Yes"),
                &tr("AddTorrentParamsWidget", "No"),
            ])
        };
        let mode = DropDown::from_strings(&[
            &tr("AddTorrentParamsWidget", "Default"),
            &tr("AddTorrentParamsWidget", "Manual"),
            &tr("AddTorrentParamsWidget", "Automatic"),
        ]);
        mode.set_tooltip_text(Some(
            &tr("AddTorrentParamsWidget", "Automatic mode means that various torrent properties(eg save path) will be decided by the associated category"),
        ));
        let note = label(&tr("AddTorrentParamsWidget", "Note: the current defaults are displayed for reference."));
        note.set_wrap(true);
        let (save_path, download_path) = (
            PathField::new(&tr("AddTorrentParamsWidget", "Choose save path")),
            PathField::new(&tr("AddTorrentParamsWidget", "Choose save path")),
        );
        let uses_download_path = answers();
        let paths = gtk4::Box::new(Orientation::Vertical, 6);
        paths.append(&note);
        paths.append(&save_path.widget);
        let question = label(&tr("AddTorrentParamsWidget", "Use another path for incomplete torrents:"));
        question.set_wrap(true);
        paths.append(&row(&[question.upcast_ref(), uses_download_path.upcast_ref()]));
        paths.append(&download_path.widget);

        let category = DropDown::builder().hexpand(true).build();
        let tags_text = Entry::builder()
            .editable(false)
            .hexpand(true)
            .placeholder_text(tr("AddTorrentParamsWidget", "Click [...] button to add/remove tags."))
            .build();
        let edit_tags =
            Button::builder().label("...").tooltip_text(tr("AddTorrentParamsWidget", "Add/remove tags")).build();
        let (starts, to_queue_top) = (answers(), answers());
        let layout = DropDown::from_strings(&[
            &tr("AddTorrentParamsWidget", "Default"),
            &tr("AddTorrentParamsWidget", "Original"),
            &tr("AddTorrentParamsWidget", "Create subfolder"),
            &tr("AddTorrentParamsWidget", "Don't create subfolder"),
        ]);
        let condition = DropDown::from_strings(&[
            &tr("AddTorrentParamsWidget", "Default"),
            &tr("AddTorrentParamsWidget", "None"),
            &tr("AddTorrentParamsWidget", "Metadata received"),
            &tr("AddTorrentParamsWidget", "Files checked"),
        ]);
        let choices = Grid::builder().row_spacing(6).column_spacing(6).build();
        for (line, (title, field)) in (0..).zip([
            (&tr("AddTorrentParamsWidget", "Content layout:"), &layout),
            (&tr("AddTorrentParamsWidget", "Start torrent:"), &starts),
            (&tr("AddTorrentParamsWidget", "Stop condition:"), &condition),
            (&tr("AddTorrentParamsWidget", "Add to top of queue:"), &to_queue_top),
        ]) {
            choices.attach(&label(title), 0, line, 1, 1);
            choices.attach(field, 1, line, 1, 1);
        }
        let seed_mode = check(&tr("AddTorrentParamsWidget", "Seed mode"), false);
        seed_mode.set_tooltip_text(Some(
            &paragraphs(&tr("AddTorrentParamsWidget", "<p>If set, qBittorrent will assume that all files are present for this torrent and that they all match the hashes in the torrent file. The use case for this mode is if a torrent is created and seeded, or if the user already knows that all the files are complete, this is a way to perform only basic file checks and skip initial hash checks.</p><p>The piece hash will be checked when it is requested for the first time by a peer. If a hash check fails, all files in this torrent will be rechecked.</p>")),
        ));
        let limits = ShareLimitFields::new();

        let widget = gtk4::Box::new(Orientation::Vertical, 6);
        widget.append(&row(&[
            label(&tr("AddTorrentParamsWidget", "Torrent Management Mode:")).upcast_ref(),
            mode.upcast_ref(),
        ]));
        widget.append(&framed(&tr("AddTorrentParamsWidget", "Save at"), &paths));
        widget.append(&row(&[label(&tr("AddTorrentParamsWidget", "Category:")).upcast_ref(), category.upcast_ref()]));
        widget.append(&row(&[
            label(&tr("AddTorrentParamsWidget", "Tags:")).upcast_ref(),
            tags_text.upcast_ref(),
            edit_tags.upcast_ref(),
        ]));
        widget.append(&choices);
        widget.append(&seed_mode);
        widget.append(&framed(&tr("AddTorrentParamsWidget", "Torrent share limits"), &limits.widget));

        let inner = Rc::new(Inner {
            settings,
            session,
            categories,
            known_tags,
            given: RefCell::default(),
            offered: RefCell::default(),
            tags: RefCell::default(),
            manual: RefCell::default(),
            is_filling: Cell::default(),
            mode,
            note,
            paths,
            save_path,
            uses_download_path,
            download_path,
            category,
            tags_text,
            starts,
            layout,
            condition,
            to_queue_top,
            seed_mode,
            limits,
        });
        inner.connect(&edit_tags);
        let form = Self { widget, inner };
        form.set(AddOptions::default());
        form
    }

    pub fn set(&self, options: AddOptions) {
        let inner = &self.inner;
        inner.is_filling.set(true);
        choose(&inner.mode, &MODES, options.auto_tmm);
        let offered = offered_categories(&options.category, String::new(), &inner.categories);
        let names: Vec<_> = offered.iter().map(String::as_str).collect();
        inner.category.set_model(Some(&StringList::new(&names)));
        inner.category.set_selected(0);
        inner.offered.replace(offered);
        inner.tags.replace(options.tags.clone());
        inner.show_tags();
        choose(&inner.starts, &ANSWERS, options.stopped.map(|stopped| !stopped));
        choose(&inner.layout, &LAYOUTS, options.content_layout);
        choose(&inner.condition, &CONDITIONS, options.stop_condition);
        choose(&inner.to_queue_top, &ANSWERS, options.to_queue_top);
        inner.seed_mode.set_active(options.seed_mode);
        inner.show_limit_defaults();
        inner.limits.set(options.share_limits);
        inner.manual.replace(ManualPaths {
            save: options.save_path.to_string(),
            uses_download: options.use_download_path,
            download: options.download_path.to_string(),
        });
        inner.given.replace(options);
        inner.is_filling.set(false);
        inner.show_paths();
    }

    pub fn get(&self) -> AddOptions {
        let inner = &self.inner;
        let mode = chosen(&inner.mode, &MODES);
        // The paths only count if they do not follow the category.
        let paths = if mode == Some(false) { inner.manual.borrow().clone() } else { ManualPaths::default() };
        let download = if paths.uses_download == Some(true) { paths.download.as_str() } else { "" };
        AddOptions {
            category: inner.category_name(),
            tags: inner.tags.borrow().clone(),
            auto_tmm: mode,
            save_path: clean_path(&paths.save),
            use_download_path: paths.uses_download,
            download_path: clean_path(download),
            stopped: chosen(&inner.starts, &ANSWERS).map(|starts| !starts),
            content_layout: chosen(&inner.layout, &LAYOUTS),
            stop_condition: chosen(&inner.condition, &CONDITIONS),
            to_queue_top: chosen(&inner.to_queue_top, &ANSWERS),
            seed_mode: inner.seed_mode.is_active(),
            share_limits: inner.limits.get(),
            ..inner.given.borrow().clone()
        }
    }
}

impl Inner {
    fn connect(self: &Rc<Self>, edit_tags: &Button) {
        let on = |field: &DropDown, run: fn(&Self)| {
            let weak = Rc::downgrade(self);
            field.connect_selected_notify(move |_| {
                weak.upgrade().filter(|inner| !inner.is_filling.get()).inspect(|inner| run(inner));
            });
        };
        on(&self.mode, Self::show_paths);
        on(&self.category, |inner| {
            inner.show_limit_defaults();
            inner.show_paths();
        });
        on(&self.uses_download_path, |inner| {
            inner.manual.borrow_mut().uses_download = chosen(&inner.uses_download_path, &ANSWERS);
            inner.show_paths();
        });
        let on = |field: &PathField, keep: fn(&mut ManualPaths, String)| {
            let weak = Rc::downgrade(self);
            field.entry.connect_changed(move |entry| {
                let inner = weak.upgrade().filter(|inner| !inner.is_filling.get());
                inner.inspect(|inner| keep(&mut inner.manual.borrow_mut(), entry.text().trim().to_owned()));
            });
        };
        on(&self.save_path, |manual, path| manual.save = path);
        on(&self.download_path, |manual, path| manual.download = path);
        let weak = Rc::downgrade(self);
        edit_tags.connect_clicked(move |button| {
            let (Some(inner), Some(window)) = (weak.upgrade(), button.root().and_downcast::<Window>()) else { return };
            let weak = weak.clone();
            choose_tags(&window, &inner.settings, &inner.known_tags, &inner.tags.borrow(), move |tags| {
                let Some(inner) = weak.upgrade() else { return };
                inner.tags.replace(tags);
                inner.show_tags();
            });
        });
    }

    fn category_name(&self) -> String {
        self.offered.borrow().get(self.category.selected() as usize).cloned().unwrap_or_default()
    }

    fn show_tags(&self) {
        let tags = self.tags.borrow();
        self.tags_text.set_text(&tags.iter().map(Tag::as_str).collect::<Vec<_>>().join(", "));
    }

    fn show_limit_defaults(&self) {
        let name = self.category_name();
        let limits = self.categories.share_limits(&name, self.session.share_limits());
        self.limits.set_defaults(limits, !name.is_empty());
    }

    /// Empty fields show the paths that they stand for.
    fn show_paths(&self) {
        let was_filling = self.is_filling.replace(true);
        let (mode, name) = (chosen(&self.mode, &MODES), self.category_name());
        let is_manual = mode == Some(false);
        let is_automatic = mode.unwrap_or_else(|| self.session.auto_tmm_by_default());
        let (defaults, manual) = (self.session.default_paths(), self.manual.borrow().clone());
        let uses_download = if is_manual {
            manual.uses_download
        } else if is_automatic {
            let option = self.categories.get(&name).and_then(|options| options.download_path.as_ref());
            option.map(|option| *option != DownloadPathOption::Disabled)
        } else {
            Some(defaults.download_enabled)
        };
        choose(&self.uses_download_path, &ANSWERS, uses_download);
        let has_download = is_manual && uses_download == Some(true);
        self.save_path.entry.set_text(if is_manual { &manual.save } else { "" });
        self.download_path.entry.set_text(if has_download { &manual.download } else { "" });
        self.paths.set_sensitive(is_manual);
        self.note.set_visible(!is_manual);
        self.download_path.widget.set_sensitive(has_download);

        let follows_category = is_automatic || self.session.category_paths_in_manual_mode();
        let save = if follows_category { self.categories.save_path(&name, &defaults) } else { defaults.save.clone() };
        self.save_path.entry.set_placeholder_text(Some(save.as_str()));
        let download = if uses_download.unwrap_or(defaults.download_enabled) {
            let of_category = self.categories.download_path(&name, &defaults).filter(|_| follows_category);
            of_category.unwrap_or(defaults.download).into_string()
        } else {
            String::new()
        };
        self.download_path.entry.set_placeholder_text(Some(&download));
        self.is_filling.set(was_filling);
    }
}
