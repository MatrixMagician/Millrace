//! Makes a torrent from the user's files. Ported from upstream's `torrentcreatordialog.cpp`.

use std::fs;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::gio::{self, File, ListStore};
use gtk4::glib::{self, Propagation};
use gtk4::prelude::*;
use gtk4::{
    Align, Button, CheckButton, DropDown, Entry, FileDialog, FileFilter, Label, ProgressBar, ScrolledWindow, TextView,
    Window,
};
use mr_config::{SettingsStore, Utf8PathBuf};
use mr_core::{
    AddOutcome, CoreHandle, CreatedFile, CreatorParams, ShareLimits, TorrentCreator, count_pieces, is_valid_path,
    seed_options,
};
use mr_engine::TorrentFormat;
use mr_net::friendly_unit_with;
use tokio::runtime::Handle;

use crate::add_dialog::{check, framed, row};
use crate::dialogs::{add_buttons, new_dialog};
use crate::drops::accept_drops;
use crate::option_fields::follow;
use crate::option_pages::{append, column, label, table};
use crate::saved_size::keep_size;
use crate::texts::{Phrase, fill, phrase, tr};
use crate::trackers_tab::warn;

const LAST_SOURCE: &str = "TorrentCreator/LastAddPath";
const LAST_FOLDER: &str = "TorrentCreator/LastSavePath";
const PIECE_SIZE: &str = "TorrentCreator/PieceSize";
const FORMAT: &str = "TorrentCreator/TorrentFormat";
const IGNORES_DOTFILES: &str = "TorrentCreator/IgnoreDotfiles";
const IS_PRIVATE: &str = "TorrentCreator/PrivateTorrent";
const SEEDS: &str = "TorrentCreator/StartSeeding";
const IGNORES_LIMITS: &str = "TorrentCreator/IgnoreRatio";
const TRACKERS: &str = "TorrentCreator/TrackerList";
const WEB_SEEDS: &str = "TorrentCreator/WebSeedList";
const COMMENT: &str = "TorrentCreator/Comments";
const SOURCE: &str = "TorrentCreator/Source";

/// The settings hold the place in this list.
const FORMATS: [TorrentFormat; 3] = [TorrentFormat::V2, TorrentFormat::Hybrid, TorrentFormat::V1];
const EXTENSION: &str = ".torrent";
const FAILED: Phrase = phrase("TorrentCreatorDialog", "Torrent creation failed", "");
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

/// Dropping it cancels what it is creating.
pub struct CreatorDialog {
    pub window: Window,
    settings: Arc<SettingsStore>,
    core: CoreHandle,
    runtime: Handle,
    creator: TorrentCreator,
    /// Everything that the user can change.
    fields: gtk4::Box,
    path: Entry,
    format: DropDown,
    piece_size: DropDown,
    count: Button,
    pieces: Label,
    ignores_dotfiles: CheckButton,
    is_private: CheckButton,
    seeds: CheckButton,
    ignores_limits: CheckButton,
    trackers: TextView,
    web_seeds: TextView,
    comment: TextView,
    source: Entry,
    progress: ProgressBar,
    accept: Button,
}

/// 0 selects a size automatically.
fn piece_sizes() -> impl Iterator<Item = i32> {
    std::iter::once(0).chain((4..=17).map(|shift| 1024 << shift))
}

fn text_of(field: &TextView) -> String {
    let buffer = field.buffer();
    buffer.text(&buffer.start_iter(), &buffer.end_iter(), false).into()
}

impl CreatorDialog {
    /// `runtime` is that of the session.
    pub fn new(parent: &Window, settings: &Arc<SettingsStore>, core: CoreHandle, runtime: Handle) -> Rc<Self> {
        let (window, content) = new_dialog(parent, &tr("TorrentCreatorDialog", "Torrent Creator"));
        window.set_modal(false);
        keep_size(&window, settings, "TorrentCreatorDialog", (600, 700));
        let flag = |key, default, title: &str| check(title, settings.get(key, default));
        let text = |key| settings.get(key, String::new());
        let choice = |names: &[&str], key, default: i32| {
            let list = DropDown::from_strings(names);
            let last = u32::try_from(names.len()).unwrap_or(u32::MAX).saturating_sub(1);
            list.set_selected(u32::try_from(settings.get(key, default)).unwrap_or(0).min(last));
            list.set_halign(Align::Start);
            list
        };
        let area = |key, tooltip: Option<&str>| {
            let field = TextView::builder().accepts_tab(false).build();
            field.set_tooltip_text(tooltip);
            field.buffer().set_text(&text(key));
            let frame = ScrolledWindow::builder().child(&field).has_frame(true).min_content_height(70).hexpand(true);
            (frame.build(), field)
        };

        let last_source = text(LAST_SOURCE);
        let home = || glib::home_dir().to_string_lossy().into_owned();
        let last_source = if last_source.is_empty() { home() } else { last_source };
        let path = Entry::builder().text(last_source).editable(false).hexpand(true).build();
        let (file, folder) = (
            Button::with_label(&tr("TorrentCreatorDialog", "Select file")),
            Button::with_label(&tr("TorrentCreatorDialog", "Select folder")),
        );
        let hint = Label::builder()
            .label(tr("TorrentCreatorDialog", "[Drag and drop area]"))
            .sensitive(false)
            .hexpand(true)
            .build();
        let what = column();
        append(
            &what,
            &[
                &row(&[label(&tr("TorrentCreatorDialog", "Path:")).upcast_ref(), path.upcast_ref()]),
                &row(&[hint.upcast_ref(), file.upcast_ref(), folder.upcast_ref()]),
            ],
        );

        let format = choice(&["V2", &tr("TorrentCreatorDialog", "Hybrid"), "V1"], FORMAT, 1);
        let sizes: Vec<_> = piece_sizes()
            .map(|size| match u64::try_from(size) {
                Ok(size) if size > 0 => friendly_unit_with(Some(size), Some(0)),
                _ => tr("TorrentCreatorDialog", "Auto").into_owned(),
            })
            .collect();
        let piece_size = choice(&sizes.iter().map(String::as_str).collect::<Vec<_>>(), PIECE_SIZE, 0);
        let (count, pieces) =
            (Button::with_label(&tr("TorrentCreatorDialog", "Calculate number of pieces:")), label("0"));
        let ignores_dotfiles = flag(IGNORES_DOTFILES, true, &tr("TorrentCreatorDialog", "Ignore dotfiles"));
        ignores_dotfiles.set_tooltip_text(Some(
            &tr("TorrentCreatorDialog", "If checked, filenames starting with a period punctuation mark `.` will not be added to the created torrent."),
        ));
        let is_private =
            flag(IS_PRIVATE, false, &tr("TorrentCreatorDialog", "Private torrent (Won't distribute on DHT network)"));
        let seeds = flag(SEEDS, false, &tr("TorrentCreatorDialog", "Start seeding immediately"));
        let ignores_limits =
            flag(IGNORES_LIMITS, false, &tr("TorrentCreatorDialog", "Ignore share ratio limits for this torrent"));
        follow(&seeds, &ignores_limits);
        let how = column();
        let sizes = row(&[piece_size.upcast_ref(), count.upcast_ref(), pieces.upcast_ref()]);
        append(
            &how,
            &[
                &table(&[
                    (&tr("TorrentCreatorDialog", "Torrent format:"), &format),
                    (&tr("TorrentCreatorDialog", "Piece size:"), &sizes),
                ]),
                &ignores_dotfiles,
                &is_private,
                &seeds,
                &ignores_limits,
            ],
        );

        let (trackers_frame, trackers) = area(
            TRACKERS,
            Some(&tr("TorrentCreatorDialog", "You can separate tracker tiers / groups with an empty line.")),
        );
        let (web_seeds_frame, web_seeds) = area(WEB_SEEDS, None);
        let (comment_frame, comment) = area(COMMENT, None);
        let source = Entry::builder().text(text(SOURCE)).build();
        let about = table(&[
            (&tr("TorrentCreatorDialog", "Tracker URLs:"), &trackers_frame),
            (&tr("TorrentCreatorDialog", "Web seed URLs:"), &web_seeds_frame),
            (&tr("TorrentCreatorDialog", "Comments:"), &comment_frame),
            (&tr("TorrentCreatorDialog", "Source:"), &source),
        ]);

        let fields = column();
        append(
            &fields,
            &[
                &framed(&tr("TorrentCreatorDialog", "Select file/folder to share"), &what),
                &framed(&tr("TorrentCreatorDialog", "Settings"), &how),
                &framed(&tr("TorrentCreatorDialog", "Fields"), &about),
            ],
        );
        content.append(&ScrolledWindow::builder().child(&fields).vexpand(true).build());
        let progress = ProgressBar::builder().show_text(true).hexpand(true).valign(Align::Center).build();
        content.append(&row(&[label(&tr("TorrentCreatorDialog", "Progress:")).upcast_ref(), progress.upcast_ref()]));
        let (_, accept) = add_buttons(&window, &content, &tr("TorrentCreatorDialog", "Create Torrent"));

        let dialog = Rc::new(Self {
            window,
            settings: Arc::clone(settings),
            creator: TorrentCreator::new(core.clone(), settings),
            core,
            runtime,
            fields,
            path,
            format,
            piece_size,
            count,
            pieces,
            ignores_dotfiles,
            is_private,
            seeds,
            ignores_limits,
            trackers,
            web_seeds,
            comment,
            source,
            progress,
            accept,
        });
        dialog.on_click(&file, |dialog| dialog.choose_source(false));
        dialog.on_click(&folder, |dialog| dialog.choose_source(true));
        dialog.on_click(&dialog.count, Self::count);
        dialog.on_click(&dialog.accept, Self::ask_where_to_save);
        let weak = Rc::downgrade(&dialog);
        accept_drops(&dialog.window, move |sources| {
            weak.upgrade().inspect(|dialog| dialog.set_source(&sources[0]));
        });
        let weak = Rc::downgrade(&dialog);
        dialog.window.connect_close_request(move |_| {
            weak.upgrade().inspect(|dialog| dialog.save());
            Propagation::Proceed
        });
        dialog
    }

    fn on_click(self: &Rc<Self>, button: &Button, run: fn(&Rc<Self>)) {
        let weak = Rc::downgrade(self);
        button.connect_clicked(move |_| {
            weak.upgrade().as_ref().inspect(|dialog| run(dialog));
        });
    }

    pub fn set_source(&self, path: &str) {
        // The torrent that is being created keeps its own.
        if self.fields.is_sensitive() {
            self.path.set_text(path);
            self.progress.set_fraction(0.0);
        }
    }

    fn save(&self) {
        let set = |key, value: &str| self.settings.set(key, &value.to_owned());
        set(LAST_SOURCE, &self.path.text());
        for (key, list) in [(FORMAT, &self.format), (PIECE_SIZE, &self.piece_size)] {
            self.settings.set(key, &i32::try_from(list.selected()).unwrap_or(0));
        }
        self.settings.set(IGNORES_DOTFILES, &self.ignores_dotfiles.is_active());
        self.settings.set(IS_PRIVATE, &self.is_private.is_active());
        self.settings.set(SEEDS, &self.seeds.is_active());
        self.settings.set(IGNORES_LIMITS, &self.ignores_limits.is_active());
        set(TRACKERS, &text_of(&self.trackers));
        set(WEB_SEEDS, &text_of(&self.web_seeds));
        set(COMMENT, &text_of(&self.comment));
        set(SOURCE, &self.source.text());
    }

    fn choose_source(self: &Rc<Self>, is_folder: bool) {
        let title = if is_folder {
            tr("TorrentCreatorDialog", "Select folder")
        } else {
            tr("TorrentCreatorDialog", "Select file")
        };
        let chooser = FileDialog::builder().title(title).build();
        let current = File::for_path(self.path.text());
        if current.query_file_type(gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE) == gio::FileType::Directory {
            chooser.set_initial_folder(Some(&current));
        } else {
            chooser.set_initial_file(Some(&current));
        }
        let (window, weak) = (self.window.clone(), Rc::downgrade(self));
        glib::spawn_future_local(async move {
            let chosen = if is_folder {
                chooser.select_folder_future(Some(&window)).await
            } else {
                chooser.open_future(Some(&window)).await
            };
            // An error means that the user chose nothing.
            let path = chosen.ok().and_then(|file| file.path());
            if let (Some(dialog), Some(path)) = (weak.upgrade(), path.as_deref().and_then(|path| path.to_str())) {
                dialog.set_source(path);
            }
        });
    }

    fn params(&self, torrent_file: Utf8PathBuf) -> CreatorParams {
        CreatorParams {
            source: self.path.text().as_str().into(),
            torrent_file,
            format: FORMATS.get(self.format.selected() as usize).copied().unwrap_or(TorrentFormat::Hybrid),
            piece_size: piece_sizes().nth(self.piece_size.selected() as usize).unwrap_or(0),
            is_private: self.is_private.is_active(),
            ignore_dotfiles: self.ignores_dotfiles.is_active(),
            comment: text_of(&self.comment),
            source_tag: self.source.text().into(),
            trackers: text_of(&self.trackers).trim().lines().map(str::to_owned).collect(),
            url_seeds: text_of(&self.web_seeds).lines().map(str::to_owned).collect(),
        }
    }

    fn count(self: &Rc<Self>) {
        self.count.set_sensitive(false);
        self.pieces.set_text(&tr("TorrentCreatorDialog", "Calculating..."));
        let params = self.params(Utf8PathBuf::new());
        let counting = self.runtime.spawn_blocking(move || count_pieces(&params));
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let count = counting.await.unwrap_or(0);
            let Some(dialog) = weak.upgrade() else { return };
            dialog.pieces.set_text(&count.to_string());
            dialog.count.set_sensitive(true);
        });
    }

    fn ask_where_to_save(self: &Rc<Self>) {
        let source = Utf8PathBuf::from(self.path.text().as_str());
        if fs::File::open(&source).is_err() {
            return warn(
                &self.window,
                &FAILED.tr(),
                &tr("TorrentCreatorDialog", "Reason: Path to file/folder is not readable."),
            );
        }
        let filter = FileFilter::new();
        filter.set_name(Some(&tr("TorrentCreatorDialog", "Torrent Files (*.torrent)")));
        filter.add_suffix("torrent");
        let filters = ListStore::from_iter([filter]);
        let chooser = FileDialog::builder()
            .title(tr("TorrentCreatorDialog", "Select where to save the new torrent"))
            .filters(&filters)
            .build();
        let folder: String = self.settings.get(LAST_FOLDER, String::new());
        let folder = if folder.is_empty() { glib::home_dir() } else { folder.into() };
        chooser.set_initial_folder(Some(&File::for_path(folder)));
        chooser.set_initial_name(Some(&format!("{}{EXTENSION}", source.file_name().unwrap_or_default())));
        let (window, weak) = (self.window.clone(), Rc::downgrade(self));
        glib::spawn_future_local(async move {
            // An error means that the user chose nothing.
            let Ok(chosen) = chooser.save_future(Some(&window)).await else { return };
            let path = chosen.path().and_then(|path| Utf8PathBuf::from_path_buf(path).ok());
            if let (Some(dialog), Some(path)) = (weak.upgrade(), path) {
                dialog.create(path);
            }
        });
    }

    /// Creates the torrent file at `path`, which gets the usual extension.
    pub fn create(self: &Rc<Self>, mut path: Utf8PathBuf) {
        if !path.as_str().to_ascii_lowercase().ends_with(EXTENSION) {
            path = format!("{path}{EXTENSION}").into();
        }
        if !is_valid_path(&path) {
            let name = path.file_name().unwrap_or_default();
            return warn(
                &self.window,
                &tr("TorrentCreatorDialog", "Invalid file name"),
                &fill(&tr("TorrentCreatorDialog", "The name is invalid: \"%1\""), &[name]),
            );
        }
        if let Some(folder) = path.parent() {
            self.settings.set(LAST_FOLDER, &folder.to_string());
        }
        let id = {
            let _guard = self.runtime.enter();
            self.creator.create(self.params(path), false)
        };
        let Some(id) = id else {
            return warn(&self.window, &FAILED.tr(), &tr("TorrentCreatorController", "Too many active tasks"));
        };
        self.set_busy(true);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            loop {
                glib::timeout_future(PROGRESS_INTERVAL).await;
                let Some(dialog) = weak.upgrade() else { return };
                let Some(task) = dialog.creator.task(&id) else { return };
                let Some(outcome) = task.outcome else {
                    dialog.progress.set_fraction(f64::from(task.percent) / 100.0);
                    continue;
                };
                dialog.set_busy(false);
                match outcome {
                    Ok(created) => dialog.finish(&task.params, &created),
                    Err(reason) => warn(&dialog.window, &FAILED.tr(), &reason),
                }
                return;
            }
        });
    }

    fn set_busy(&self, is_busy: bool) {
        self.fields.set_sensitive(!is_busy);
        self.accept.set_sensitive(!is_busy);
        self.window.set_cursor_from_name(is_busy.then_some("wait"));
    }

    fn finish(&self, params: &CreatorParams, created: &CreatedFile) {
        self.progress.set_fraction(1.0);
        warn(
            &self.window,
            &tr("TorrentCreatorDialog", "Torrent creator"),
            &format!("{}\n{}", tr("TorrentCreatorDialog", "Torrent created:"), created.path),
        );
        if !self.seeds.is_active() {
            return;
        }
        let mut options = seed_options(&params.source);
        if self.ignores_limits.is_active() {
            const NONE: i32 = ShareLimits::UNLIMITED;
            options.share_limits = ShareLimits {
                ratio: f64::from(NONE),
                seeding_minutes: NONE,
                inactive_seeding_minutes: NONE,
                ..ShareLimits::default()
            };
        }
        let (core, file) = (self.core.clone(), created.path.clone());
        let adding = self.runtime.spawn(async move {
            let Some(torrent) = core.load_source(file.as_str()).await else { return AddOutcome::Refused };
            // The user has just made it, so the file must not go like one that was downloaded, and it is no news.
            core.add_loaded(torrent.params.into(), &options).await
        });
        let window = self.window.downgrade();
        glib::spawn_future_local(async move {
            if !matches!(adding.await, Ok(AddOutcome::Refused)) {
                return;
            }
            // Upstream gives the reason instead, which only the log has here.
            let text =
                tr("TorrentCreatorDialog", "Add torrent to transfer list failed.") + "\nThe execution log says why.";
            window.upgrade().inspect(|window| warn(window, &tr("TorrentCreatorDialog", "Add torrent failed"), &text));
        });
    }
}
