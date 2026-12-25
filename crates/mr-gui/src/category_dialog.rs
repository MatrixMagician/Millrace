//! Asks for the properties of a category. Ported from upstream's `torrentcategorydialog.cpp`.

use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use gtk4::{AlertDialog, Button, DropDown, Entry, Frame, Grid, Label, Window};
use mr_core::{Categories, CategoryOptions, DownloadPathOption, SessionSettings};

use crate::dialogs::{add_buttons, new_dialog};
use crate::path_field::PathField;
use crate::share_limits::ShareLimitFields;
use crate::texts::tr;

const YES: u32 = 1;
const NO: u32 = 2;

struct Inner {
    session: SessionSettings,
    categories: Arc<Categories>,
    name: Entry,
    save_path: PathField,
    uses_download_path: DropDown,
    download_path: PathField,
    /// Kept while the category has no download path of its own.
    last_download_path: RefCell<String>,
    limits: ShareLimitFields,
    accept: Button,
}

/// Asks for a new category below `parent_category`, which may be empty.
pub fn create_category(
    parent: &Window,
    session: SessionSettings,
    categories: Arc<Categories>,
    parent_category: &str,
    on_accept: impl Fn(String, CategoryOptions) + 'static,
) {
    let name = if parent_category.is_empty() { String::new() } else { format!("{parent_category}/") }
        + &tr("TorrentCategoryDialog", "New Category");
    open(parent, session, categories, &name, None, on_accept);
}

pub fn edit_category(
    parent: &Window,
    session: SessionSettings,
    categories: Arc<Categories>,
    name: &str,
    on_accept: impl Fn(String, CategoryOptions) + 'static,
) {
    let Some(options) = categories.get(name).cloned() else { return };
    open(parent, session, categories, name, Some(options), on_accept);
}

/// `options` are those of a category that exists already.
fn open(
    parent: &Window,
    session: SessionSettings,
    categories: Arc<Categories>,
    name: &str,
    options: Option<CategoryOptions>,
    on_accept: impl Fn(String, CategoryOptions) + 'static,
) {
    let (window, content) = new_dialog(parent, &tr("TorrentCategoryDialog", "Torrent Category Properties"));
    let grid = Grid::builder().row_spacing(6).column_spacing(6).build();
    let name_field = Entry::builder().text(name).hexpand(true).width_chars(40).activates_default(true).build();
    let save_path = PathField::new(&tr("TorrentCategoryDialog", "Choose save path"));
    attach(&grid, 0, &tr("TorrentCategoryDialog", "Name:"), &name_field);
    attach(&grid, 1, &tr("TorrentCategoryDialog", "Save path:"), &save_path.widget);
    content.append(&grid);

    let incomplete = Grid::builder().row_spacing(6).column_spacing(6).build();
    let uses_download_path = DropDown::from_strings(&[
        &tr("TorrentCategoryDialog", "Default"),
        &tr("TorrentCategoryDialog", "Yes"),
        &tr("TorrentCategoryDialog", "No"),
    ]);
    let download_path = PathField::new(&tr("TorrentCategoryDialog", "Choose download path"));
    attach(
        &incomplete,
        0,
        &tr("TorrentCategoryDialog", "Use another path for incomplete torrents:"),
        &uses_download_path,
    );
    attach(&incomplete, 1, &tr("TorrentCategoryDialog", "Path:"), &download_path.widget);
    let limits = ShareLimitFields::new();
    for (title, child) in [
        (tr("TorrentCategoryDialog", "Save path for incomplete torrents:"), &incomplete),
        (tr("TorrentCategoryDialog", "Torrent share limits"), &limits.widget),
    ] {
        child.set_margin_top(6);
        child.set_margin_bottom(6);
        child.set_margin_start(6);
        child.set_margin_end(6);
        content.append(&Frame::builder().label(title).child(child).build());
    }
    let (_, accept) = add_buttons(&window, &content, "OK");
    window.set_default_widget(Some(&accept));

    let is_new = options.is_none();
    let options = options.unwrap_or_default();
    save_path.entry.set_text(options.save_path.as_str());
    limits.set(options.share_limits);
    let last_download_path = match &options.download_path {
        None => String::new(),
        Some(DownloadPathOption::Disabled) => {
            uses_download_path.set_selected(NO);
            String::new()
        }
        Some(DownloadPathOption::Enabled(path)) => {
            uses_download_path.set_selected(YES);
            path.to_string()
        }
    };
    name_field.set_sensitive(is_new);
    let inner = Rc::new(Inner {
        session,
        categories,
        name: name_field,
        save_path,
        uses_download_path,
        download_path,
        last_download_path: RefCell::new(last_download_path),
        limits,
        accept,
    });
    inner.show_download_path();
    inner.show_defaults();

    let weak = Rc::downgrade(&inner);
    inner.name.connect_changed(move |_| {
        weak.upgrade().inspect(|inner| inner.show_defaults());
    });
    let weak = Rc::downgrade(&inner);
    inner.uses_download_path.connect_selected_notify(move |_| {
        let Some(inner) = weak.upgrade() else { return };
        let typed = inner.download_path.path();
        if !typed.as_str().is_empty() {
            *inner.last_download_path.borrow_mut() = typed.into_string();
        }
        inner.show_download_path();
        inner.show_defaults();
    });
    let (state, asking) = (RefCell::new(Some(Rc::clone(&inner))), window.downgrade());
    let weak = Rc::downgrade(&inner);
    inner.accept.connect_clicked(move |_| {
        let (Some(inner), Some(window)) = (weak.upgrade(), asking.upgrade()) else { return };
        let name = inner.name.text().to_string();
        if let Some((title, text)) = problem(&inner.categories, &name).filter(|_| is_new) {
            return AlertDialog::builder().message(title).detail(text).modal(true).build().show(Some(&window));
        }
        on_accept(name, inner.options());
        window.close();
    });
    // Keeps the state alive until the window goes.
    window.connect_destroy(move |_| drop(state.take()));
    window.present();
    if is_new {
        inner.name.grab_focus();
        let start = name.rfind('/').map_or(0, |slash| name[..=slash].chars().count());
        inner.name.select_region(i32::try_from(start).unwrap_or(0), -1);
    }
}

fn attach(grid: &Grid, row: i32, label: &str, field: &impl IsA<gtk4::Widget>) {
    grid.attach(&Label::builder().label(label).xalign(0.0).build(), 0, row, 1, 1);
    grid.attach(field, 1, row, 1, 1);
}

fn problem(categories: &Categories, name: &str) -> Option<(Cow<'static, str>, Cow<'static, str>)> {
    if !Categories::is_valid_name(name) {
        let rules = tr(
            "TorrentCategoryDialog",
            "Category name cannot contain '\\'.\nCategory name cannot start/end with '/'.\nCategory name cannot contain '//' sequence.",
        );
        return Some((tr("TorrentCategoryDialog", "Invalid category name"), rules));
    }
    categories.contains(name).then(|| {
        let text = tr(
            "TorrentCategoryDialog",
            "Category with the given name already exists.\nPlease choose a different name and try again.",
        );
        (tr("TorrentCategoryDialog", "Category creation error"), text)
    })
}

impl Inner {
    fn options(&self) -> CategoryOptions {
        CategoryOptions {
            save_path: self.save_path.path(),
            download_path: match self.uses_download_path.selected() {
                YES => Some(DownloadPathOption::Enabled(self.download_path.path())),
                NO => Some(DownloadPathOption::Disabled),
                _ => None,
            },
            share_limits: self.limits.get(),
        }
    }

    fn show_download_path(&self) {
        let has_own = self.uses_download_path.selected() == YES;
        self.download_path.widget.set_sensitive(has_own);
        let path = if has_own { self.last_download_path.borrow().clone() } else { String::new() };
        self.download_path.entry.set_text(&path);
    }

    /// Shows what empty fields stand for.
    fn show_defaults(&self) {
        let name = self.name.text();
        let defaults = self.session.default_paths();
        let mut categories = (*self.categories).clone();
        let download_path = self.options().download_path.map(|option| match option {
            DownloadPathOption::Enabled(_) => DownloadPathOption::Enabled("".into()),
            DownloadPathOption::Disabled => DownloadPathOption::Disabled,
        });
        let options = CategoryOptions { download_path, ..CategoryOptions::default() };
        if !categories.edit(&name, options.clone()) {
            categories.add(&name, options);
        }
        self.save_path.entry.set_placeholder_text(Some(categories.save_path(&name, &defaults).as_str()));
        let download_path = categories.download_path(&name, &defaults).unwrap_or_default();
        self.download_path.entry.set_placeholder_text(Some(download_path.as_str()));

        let parent = name.rsplit_once('/').map_or("", |(parent, _)| parent);
        let limits = self.categories.share_limits(parent, self.session.share_limits());
        self.limits.set_defaults(limits, !parent.is_empty());
        self.accept.set_sensitive(!name.is_empty());
    }
}
