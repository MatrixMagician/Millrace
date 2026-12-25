//! Opens a file of a torrent that may still be incomplete. Ported from upstream's `previewselectdialog.cpp`.

use std::cell::Ref;
use std::sync::Arc;

use gtk4::gio::{Cancellable, File, ListStore, content_type_guess};
use gtk4::glib::{self, BoxedAnyObject};
use gtk4::prelude::*;
use gtk4::{
    AlertDialog, ColumnView, ColumnViewColumn, CustomSorter, FileLauncher, Label, ListItem, ProgressBar,
    ScrolledWindow, SignalListItemFactory, SingleSelection, SortListModel, SortType, Window, pango,
};
use mr_config::{SettingsStore, Utf8Path, Utf8PathBuf};
use mr_core::TorrentView;
use mr_net::friendly_unit;

use crate::column_layout::{ColumnLayout, Hides};
use crate::columns::percent;
use crate::compare::natural;
use crate::dialogs::{add_buttons, new_dialog};
use crate::row_style::{configure_stripes, stripe};
use crate::saved_size::keep_size;
use crate::texts::{fill, tr};

/// Those that count even if the system does not know their type. Ported from `Utils::Misc::isPreviewable`.
const EXTENSIONS: [&str; 42] = [
    "3gp", "aac", "ac3", "aif", "aifc", "aiff", "asf", "au", "avi", "flac", "flv", "m3u", "m4a", "m4p", "m4v", "mid",
    "mkv", "mov", "mp2", "mp3", "mp4", "mpc", "mpe", "mpeg", "mpg", "mpp", "ogg", "ogm", "ogv", "qt", "ra", "ram",
    "rm", "rmv", "rmvb", "swa", "swf", "ts", "vob", "wav", "wma", "wmv",
];

struct Row {
    name: String,
    size: i64,
    progress: f64,
    path: Utf8PathBuf,
}

fn is_previewable(path: &Utf8Path) -> bool {
    let (kind, _) = content_type_guess(path.file_name(), None::<&[u8]>);
    let is_known = |extension: &str| EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str());
    kind.starts_with("audio") || kind.starts_with("video") || path.extension().is_some_and(is_known)
}

pub fn has_preview(torrent: &TorrentView) -> bool {
    torrent.metadata.is_some() && torrent.files.iter().any(|file| is_previewable(&file.path))
}

/// Asks for a file if there are several. `flush` makes the engine write what it holds in memory.
pub fn preview(parent: &Window, settings: &Arc<SettingsStore>, torrent: &TorrentView, flush: impl Fn() + 'static) {
    let files = torrent.files.iter().filter(|file| is_previewable(&file.path));
    let mut rows: Vec<_> = files
        .map(|file| Row {
            name: file.path.file_name().unwrap_or_default().to_owned(),
            size: file.size,
            progress: file.progress,
            path: torrent.location.join(&file.disk_path),
        })
        .collect();
    if rows.len() < 2 {
        if let Some(row) = rows.pop() {
            flush();
            open(parent, &row.path);
        }
        return;
    }

    let (window, content) = new_dialog(parent, &tr("PreviewSelectDialog", "Preview selection"));
    keep_size(&window, settings, "PreviewSelectDialog", (640, 320));
    let text = fill(
        &tr(
            "PreviewSelectDialog",
            "The following files from torrent \"%1\" support previewing, please select one of them:",
        ),
        &[&torrent.name],
    );
    content.append(&Label::builder().label(text).wrap(true).xalign(0.0).build());
    let table = ColumnView::builder().reorderable(true).show_column_separators(true).build();
    configure_stripes(&table, settings);
    for column in columns() {
        table.append_column(&column);
    }
    let (name, order) = ("PreviewSelectDialogColumns", SortType::Ascending);
    let layout = ColumnLayout::with_menu(&table, settings, name, "Name", order, Hides::None);
    let store: ListStore = rows.into_iter().map(BoxedAnyObject::new).collect();
    let selection = SingleSelection::new(Some(SortListModel::new(Some(store), Some(layout.sorter()))));
    selection.set_selected(0);
    table.set_model(Some(&selection));
    content.append(&ScrolledWindow::builder().child(&table).vexpand(true).has_frame(true).build());
    let (_, accept) = add_buttons(&window, &content, &tr("PreviewSelectDialog", "Preview"));
    let asking = window.downgrade();
    accept.connect_clicked(move |_| {
        let (Some(window), Some(item)) = (asking.upgrade(), selection.selected_item()) else { return };
        flush();
        if open(&window, &row(&item).path) {
            window.close();
        }
    });
    table.connect_activate(move |_, _| accept.emit_clicked());
    window.present();
}

/// Returns false if there is no such file.
fn open(parent: &Window, path: &Utf8Path) -> bool {
    if !path.exists() {
        let text = fill(&tr("PreviewSelectDialog", "Sorry, we can't preview this file: \"%1\"."), &[path.as_str()]);
        AlertDialog::builder()
            .message(tr("PreviewSelectDialog", "Preview impossible"))
            .detail(text)
            .modal(true)
            .build()
            .show(Some(parent));
        return false;
    }
    // The desktop tells the user what went wrong, if it can. The dialog closes, so it cannot be the parent.
    let parent = parent.transient_for().unwrap_or_else(|| parent.clone());
    let launcher = FileLauncher::new(Some(&File::for_path(path)));
    // As in upstream, the dialog closes first. On Wayland the preview may not open while the focus still moves.
    glib::idle_add_local_once(move || launcher.launch(Some(&parent), None::<&Cancellable>, |_| ()));
    true
}

fn row(object: &glib::Object) -> Ref<'_, Row> {
    object.downcast_ref::<BoxedAnyObject>().expect("every row is a file").borrow::<Row>()
}

fn columns() -> [ColumnViewColumn; 3] {
    let column = |id: &str, title: &str, width, factory: SignalListItemFactory, sorter: CustomSorter| {
        let column = ColumnViewColumn::builder().id(id).title(title).factory(&factory).sorter(&sorter);
        column.fixed_width(width).resizable(true).build()
    };
    let sorter = |compare: fn(&Row, &Row) -> std::cmp::Ordering| {
        CustomSorter::new(move |left, right| compare(&row(left), &row(right)).into())
    };
    let text = |text: fn(&Row) -> String, alignment: f32| {
        cells(
            move || Label::builder().xalign(alignment).ellipsize(pango::EllipsizeMode::End).build(),
            move |label: &Label, row| label.set_text(&text(row)),
        )
    };
    let progress = cells(
        || ProgressBar::builder().show_text(true).build(),
        |bar: &ProgressBar, row| {
            bar.set_text(Some(&percent(row.progress)));
            bar.set_fraction(row.progress);
        },
    );
    [
        column(
            "Name",
            &tr("PreviewSelectDialog", "Name"),
            380,
            text(|row| row.name.clone(), 0.0),
            sorter(|a, b| natural(&a.name, &b.name)),
        ),
        column(
            "Size",
            &tr("PreviewSelectDialog", "Size"),
            100,
            text(|row| friendly_unit(row.size.try_into().ok()), 1.0),
            sorter(|a, b| a.size.cmp(&b.size)),
        ),
        column(
            "Progress",
            &tr("PreviewSelectDialog", "Progress"),
            100,
            progress,
            sorter(|a, b| a.progress.total_cmp(&b.progress)),
        ),
    ]
}

fn cells<W: IsA<gtk4::Widget>>(
    build: impl Fn() -> W + 'static,
    show: impl Fn(&W, &Row) + 'static,
) -> SignalListItemFactory {
    let factory = SignalListItemFactory::new();
    factory.connect_setup(move |_, item| {
        item.downcast_ref::<ListItem>().inspect(|item| {
            item.set_child(Some(&build()));
            stripe(item);
        });
    });
    factory.connect_bind(move |_, item| {
        let Some(item) = item.downcast_ref::<ListItem>() else { return };
        if let (Some(cell), Some(object)) = (item.child().and_downcast::<W>(), item.item()) {
            show(&cell, &row(&object));
        }
    });
    factory
}

#[cfg(test)]
mod tests {
    use super::is_previewable;

    #[test]
    fn sound_and_pictures_that_move_have_a_preview() {
        for path in ["a/b.mkv", "B.MP3", "c.ts", "d.opus", "e.webm"] {
            assert!(is_previewable(path.into()), "{path}");
        }
        for path in ["a.mkv/b.txt", "mp3", "c.jpg", "d"] {
            assert!(!is_previewable(path.into()), "{path}");
        }
    }
}
