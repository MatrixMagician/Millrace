//! Opens a dialog for each torrent that the user adds. Ported from upstream's `guiaddtorrentmanager.cpp`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use gtk4::{AlertDialog, Window, glib};
use mr_config::SettingsStore;
use mr_core::{AddOptions, Addition, CoreHandle, LoadedTorrent, TorrentView};
use mr_engine::InfoHashes;
use tokio::runtime::Handle;

use crate::add_dialog::{AddDialog, ENABLED};
use crate::dialogs::{no, yes};
use crate::texts::{fill, tr};

const ASKS_BEFORE_MERGING: &str = "GUI/ConfirmActions/MergeTrackers";
const IS_ATTACHED: &str = "AddNewTorrentDialog/Attached";
const COMES_TO_FRONT: &str = "AddNewTorrentDialog/TopLevel";

pub struct AddManager {
    core: CoreHandle,
    settings: Arc<SettingsStore>,
    /// Reading files and downloading need it, and the thread of the window is not part of it.
    runtime: Handle,
    parent: RefCell<Option<Window>>,
    dialogs: RefCell<Vec<(InfoHashes, AddDialog)>>,
}

impl AddManager {
    pub fn new(core: CoreHandle, settings: Arc<SettingsStore>, runtime: Handle) -> Rc<Self> {
        Rc::new(Self { core, settings, runtime, parent: RefCell::default(), dialogs: RefCell::default() })
    }

    pub fn set_parent(&self, window: &Window) {
        *self.parent.borrow_mut() = Some(window.clone());
    }

    pub fn add(self: &Rc<Self>, addition: Addition) {
        let skips_dialog = addition.skips_dialog.unwrap_or_else(|| !self.settings.get(ENABLED, true));
        for source in addition.sources {
            let (core, options) = (self.core.clone(), addition.options.clone());
            if skips_dialog {
                self.runtime.spawn(async move { core.add_source(&source, &options).await });
                continue;
            }
            let manager = Rc::clone(self);
            let loading = self.runtime.spawn(async move { core.load_source(&source).await });
            glib::spawn_future_local(async move {
                // The log says why there is no torrent.
                if let Ok(Some(torrent)) = loading.await {
                    manager.show(torrent, options).await;
                }
            });
        }
    }

    /// Ported from `GUIAddTorrentManager::processTorrent`.
    async fn show(self: &Rc<Self>, torrent: LoadedTorrent, options: AddOptions) {
        let hashes = torrent.params.info().info_hashes;
        if let Some((_, dialog)) = self.dialogs.borrow().iter().find(|(known, _)| *known == hashes) {
            if let Some(metadata) = torrent.params.metadata() {
                dialog.set_metadata(&metadata);
            }
            dialog.window.present();
            return;
        }
        let view = self.core.view();
        if let Some(existing) = view.find(&hashes) {
            return self.merge(torrent, existing).await;
        }

        let parent = self.parent.borrow().clone().filter(|_| self.settings.get(IS_ATTACHED, false));
        let magnet = (!torrent.params.info().has_metadata).then(|| torrent.params.clone());
        let weak = Rc::downgrade(self);
        let session = self.core.settings().clone();
        let settings = Arc::clone(&self.settings);
        let dialog =
            AddDialog::new(parent.as_ref(), settings, session, view, torrent, options, move |torrent, options| {
                weak.upgrade().inspect(|manager| manager.finish(&hashes, torrent, options));
            });
        if self.settings.get(COMES_TO_FRONT, true) {
            dialog.window.present();
        } else {
            dialog.window.set_visible(true);
        }
        self.dialogs.borrow_mut().push((hashes, dialog));

        let Some(magnet) = magnet else { return };
        let Some(Some(metadata)) = self.core.call(move |session| session.download_metadata(magnet)).await else {
            return;
        };
        // An error means that the download was cancelled.
        if let Ok(metadata) = metadata.await
            && let Some((_, dialog)) = self.dialogs.borrow().iter().find(|(known, _)| *known == hashes)
        {
            dialog.set_metadata(&metadata);
        }
    }

    fn finish(&self, hashes: &InfoHashes, torrent: LoadedTorrent, options: Option<AddOptions>) {
        self.dialogs.borrow_mut().retain(|(known, _)| known != hashes);
        let (core, hashes) = (self.core.clone(), *hashes);
        self.runtime.spawn(async move {
            match options {
                Some(options) => {
                    core.add_loaded(torrent, &options).await;
                }
                None => {
                    core.discard(torrent);
                    core.call(move |session| session.cancel_metadata_downloads(&hashes)).await;
                }
            }
        });
    }

    async fn merge(&self, torrent: LoadedTorrent, existing: &TorrentView) {
        if !self.settings.get(ASKS_BEFORE_MERGING, true) {
            let core = self.core.clone();
            self.runtime.spawn(async move { core.add_loaded(torrent, &AddOptions::default()).await });
            return;
        }
        let (id, metadata, fields) = (existing.id, torrent.params.metadata(), torrent.params.fields());
        let new = metadata.as_ref().and_then(|metadata| metadata.describe().ok());
        let is_private = existing.metadata.as_ref().is_some_and(|metadata| metadata.is_private)
            || new.is_some_and(|metadata| metadata.is_private);
        if let Some(metadata) = metadata {
            self.core.call(move |session| session.offer_metadata(id, metadata)).await;
        }
        self.core.discard(torrent);

        let parent = self.parent.borrow().clone();
        let dialog =
            AlertDialog::builder().message(tr("GUIAddTorrentManager", "Torrent is already present")).modal(true);
        if is_private {
            let reason = tr("GUIAddTorrentManager", "Trackers cannot be merged because it is a private torrent.");
            return dialog.detail(reason).build().show(parent.as_ref());
        }
        let question = tr(
            "GUIAddTorrentManager",
            "Torrent '%1' is already in the transfer list. Do you want to merge trackers from new source?",
        );
        let question = fill(&question, &[&existing.name]);
        let default = if self.core.settings().merge_trackers() { 0 } else { 1 };
        let dialog =
            dialog.detail(question).buttons([&*yes(), &*no()]).default_button(default).cancel_button(1).build();
        if dialog.choose_future(parent.as_ref()).await == Ok(0) {
            let merge = move |session: &mut mr_core::Session| {
                session.add_trackers(id, &fields.trackers);
                session.add_url_seeds(id, &fields.url_seeds);
            };
            self.core.call(merge).await;
        }
    }
}
