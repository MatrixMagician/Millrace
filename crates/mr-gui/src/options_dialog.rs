//! The options of the program. Ported from upstream's `optionsdialog.cpp`.

use std::rc::Rc;
use std::sync::Arc;

use gtk4::gio::{SimpleAction, SimpleActionGroup};
use gtk4::prelude::*;
use gtk4::{AlertDialog, Align, Button, Entry, ListBox, ListBoxRow, PolicyType, ScrolledWindow, Stack, Window, glib};
use mr_config::SettingsStore;
use mr_core::{CoreHandle, Session, parse_ban};
use mr_webapi::{Preferences, normal_subnet};
use serde_json::{Map, Value};
use tokio::runtime::Handle;

use crate::add_options_form::AddOptionsForm;
use crate::advanced_options::{AdvancedPage, advanced};
use crate::connection_options::{bittorrent, connection};
use crate::dialogs::{new_dialog, when_closed};
use crate::download_options::downloads;
use crate::entry_dialog::{Texts, edit_entries};
use crate::icons::titled;
use crate::option_fields::Fields;
use crate::option_pages::{Schedule, behavior, rss, search, speed};
use crate::rss_tab::splitter;
use crate::saved_size::keep_size;
use crate::texts::{Phrase, fill, phrase, tr, tr_as};
use crate::theme_dialog::customize_theme;
use crate::trackers_tab::warn;
use crate::watched_list::WatchedList;
use crate::web_options::{WebPage, web};

const LAST_PAGE: &str = "OptionsDialog/LastViewedPage";
const SUBNETS: &str = "WebUI/AuthSubnetWhitelist";
const PASSWORD: &str = "WebUI/Password_PBKDF2";
/// Each has a title and an icon, which also names it inside, because the title depends on the language.
const PAGES: [(Phrase, &str); 9] = [
    (phrase("OptionsDialog", "Behavior", ""), "preferences-desktop"),
    (phrase("OptionsDialog", "Downloads", ""), "download"),
    (phrase("OptionsDialog", "Connection", ""), "network-connect"),
    (phrase("OptionsDialog", "Speed", ""), "speedometer"),
    (phrase("OptionsDialog", "BitTorrent", ""), "preferences-bittorrent"),
    (phrase("OptionsDialog", "Search", ""), "edit-find"),
    (phrase("OptionsDialog", "RSS", ""), "application-rss"),
    (phrase("OptionsDialog", "WebUI", ""), "preferences-webui"),
    (phrase("OptionsDialog", "Advanced", ""), "preferences-advanced"),
];

/// A place in the dialog that other parts of the window lead to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    Connection,
    Rss,
    SpeedGraphs,
}

const SPEED: i32 = 3;
const WEB: i32 = 7;

/// What the options need from the rest of the program.
#[derive(Clone)]
pub struct OptionsEngine {
    pub preferences: Preferences,
    pub core: CoreHandle,
    /// That of the session.
    pub runtime: Handle,
}

/// What the main window does for the dialog.
#[derive(Clone)]
pub struct Links {
    pub new_form: Rc<dyn Fn() -> AddOptionsForm>,
    /// Opens the rules of the RSS downloader above a window.
    pub open_rules: Rc<dyn Fn(&Window)>,
}

struct Options {
    window: Window,
    settings: Arc<SettingsStore>,
    engine: OptionsEngine,
    links: Links,
    fields: Fields,
    pages: ListBox,
    apply: Button,
    schedule: Schedule,
    web: WebPage,
    watched: Rc<WatchedList>,
    filter_file: Entry,
}

/// Opens the dialog once the settings are read.
pub async fn open_options(
    parent: &Window,
    settings: &Arc<SettingsStore>,
    engine: OptionsEngine,
    links: Links,
    target: Option<Target>,
) {
    let reader = engine.preferences.clone();
    let read = engine.runtime.spawn(async move { reader.read().await });
    // Otherwise the program is ending.
    if let Ok(Ok(preferences)) = read.await {
        Options::open(parent, settings, engine, links, target, preferences);
    }
}

impl Options {
    fn open(
        parent: &Window,
        settings: &Arc<SettingsStore>,
        engine: OptionsEngine,
        links: Links,
        target: Option<Target>,
        preferences: Map<String, Value>,
    ) {
        let (window, content) = new_dialog(parent, &tr("OptionsDialog", "Preferences"));
        keep_size(&window, settings, "OptionsDialog", (900, 640));
        let apply = Button::builder().label("Apply").sensitive(false).build();
        let changed = apply.clone();
        let fields = Fields::new(preferences, Arc::clone(settings), move || changed.set_sensitive(true));

        let folders = engine.preferences.watched_folders().folders();
        let watched = WatchedList::new(Arc::clone(settings), folders, Rc::clone(&links.new_form), fields.changed());
        let (connections, filter_file) = connection(&fields);
        let (speeds, schedule) = speed(&fields);
        let web = web(&fields, &engine.preferences.web_status());
        let AdvancedPage { widget: advanced, speed_graphs } = advanced(&fields);

        let (pages, stack) = (ListBox::new(), Stack::new());
        pages.add_css_class("navigation-sidebar");
        let widgets: [gtk4::Widget; 9] = [
            behavior(&fields).upcast(),
            downloads(&fields, &watched).upcast(),
            connections.upcast(),
            speeds.upcast(),
            bittorrent(&fields).upcast(),
            search(&fields).upcast(),
            rss(&fields).upcast(),
            web.widget.clone().upcast(),
            advanced.upcast(),
        ];
        for ((title, icon), page) in PAGES.iter().zip(&widgets) {
            pages.append(&titled(icon, &title.tr()).0);
            page.set_margin_end(12);
            page.set_margin_start(6);
            let scrolled =
                ScrolledWindow::builder().child(page).hscrollbar_policy(PolicyType::Automatic).vexpand(true).build();
            stack.add_named(&scrolled, Some(icon));
        }
        let (store, shown) = (Arc::clone(settings), stack.clone());
        pages.connect_row_selected(move |_, row| {
            let index = row.map_or(0, ListBoxRow::index);
            if let Some((_, name)) = usize::try_from(index).ok().and_then(|index| PAGES.get(index)) {
                shown.set_visible_child_name(name);
                store.set(LAST_PAGE, &index);
            }
        });
        content.append(&splitter(settings, "GUI/Layout/OptionsDialogSplitter", 160, &pages, &stack));

        let options = Rc::new(Self {
            window: window.clone(),
            settings: Arc::clone(settings),
            engine,
            links,
            fields,
            pages,
            apply,
            schedule,
            web,
            watched,
            filter_file,
        });
        options.add_buttons(&content);
        options.add_actions();
        let page = match target {
            None => settings.get(LAST_PAGE, 0),
            Some(Target::Connection) => 2,
            Some(Target::Rss) => 6,
            Some(Target::SpeedGraphs) => 8,
        };
        options.show_page(page);
        // This keeps the dialog alive.
        when_closed(&window, move || drop(options));
        window.present();
        if target == Some(Target::SpeedGraphs) {
            // The page scrolls to what has the focus once it has a size.
            glib::idle_add_local_once(move || {
                speed_graphs.grab_focus();
            });
        }
    }

    fn show_page(&self, index: i32) {
        let row = self.pages.row_at_index(index).or_else(|| self.pages.row_at_index(0));
        self.pages.select_row(row.as_ref());
    }

    fn add_buttons(self: &Rc<Self>, content: &gtk4::Box) {
        let buttons = gtk4::Box::builder().spacing(6).halign(Align::End).build();
        let (accept, cancel) = (Button::with_label("OK"), Button::with_label("Cancel"));
        let weak = Rc::downgrade(self);
        accept.connect_clicked(move |_| {
            let Some(options) = weak.upgrade() else { return };
            if !options.apply.is_sensitive() || options.apply() {
                options.window.close();
            }
        });
        let window = self.window.downgrade();
        cancel.connect_clicked(move |_| {
            window.upgrade().inspect(Window::close);
        });
        let weak = Rc::downgrade(self);
        self.apply.connect_clicked(move |_| {
            weak.upgrade().inspect(|options| {
                options.apply();
            });
        });
        for button in [&accept, &cancel, &self.apply] {
            buttons.append(button);
        }
        content.append(&buttons);
    }

    /// Returns false if something is wrong, and shows it.
    fn apply(&self) -> bool {
        if self.schedule.is_empty() {
            self.show_page(SPEED);
            warn(
                &self.window,
                &tr("OptionsDialog", "Time Error"),
                &tr("OptionsDialog", "The start time and the end time can't be the same."),
            );
            return false;
        }
        let has_password = !self.settings.get(PASSWORD, Vec::<u8>::new()).is_empty();
        if let Some((title, text)) = self.web.problem(has_password) {
            self.show_page(WEB);
            warn(&self.window, &title, &text);
            return false;
        }
        let mut changes = self.fields.save();
        if !self.web.has_username() {
            changes.remove("web_ui_username");
        }
        if !self.web.has_password() {
            changes.remove("web_ui_password");
        }
        // The tracker only starts anew if this is there as well.
        if changes.keys().any(|name| name.starts_with("embedded_tracker")) {
            let is_enabled = self.settings.get("BitTorrent/TrackerEnabled", false);
            changes.entry("enable_embedded_tracker").or_insert(is_enabled.into());
        }
        let (preferences, watched) = (self.engine.preferences.clone(), self.watched.take_changes());
        let change = self.engine.runtime.spawn(async move {
            if let Some(changes) = watched {
                let folders = preferences.watched_folders().clone();
                // It only fails if it panics, and the settings can still be saved then.
                let _ = tokio::task::spawn_blocking(move || changes.apply(&folders)).await;
            }
            preferences.change(changes).await
        });
        self.apply.set_sensitive(false);
        glib::spawn_future_local(async move {
            if let Ok(Err(error)) = change.await {
                AlertDialog::builder()
                    .message(tr("OptionsDialog", "Preferences"))
                    .detail(error.to_string())
                    .build()
                    .show(None::<&Window>);
            }
        });
        true
    }

    fn add_actions(self: &Rc<Self>) {
        let actions = SimpleActionGroup::new();
        let on = |name: &str, run: fn(&Rc<Self>)| {
            let action = SimpleAction::new(name, None);
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, _| {
                weak.upgrade().inspect(run);
            });
            actions.add_action(&action);
        };
        on("rss-rules", |options| (options.links.open_rules)(&options.window));
        on("customize-theme", |options| {
            customize_theme(&options.window, &options.settings, options.engine.core.clone());
        });
        on("test-mail", |options| {
            let _guard = options.engine.runtime.enter();
            options.engine.preferences.send_test_email();
            let text = &tr(
                "OptionsDialog",
                "Attempted to send test email.\nCheck your inbox to confirm success.\nCheck the Execution Log \
        for errors.",
            );
            warn(&options.window, &tr("OptionsDialog", "Test email"), text);
        });
        on("reload-filter", Self::reload_filter);
        on("ban-list", Self::edit_bans);
        on("subnets", Self::edit_subnets);
        on("copy-api-key", |options| options.window.clipboard().set_text(&options.web.api_key.get()));
        on("renew-api-key", |options| {
            let (title, text) = if options.web.api_key.get().is_empty() {
                (
                    &tr("OptionsDialog", "Generate API key"),
                    &tr(
                        "OptionsDialog",
                        "Generate an API key? This key can be used to interact with qBittorrent's API.",
                    ),
                )
            } else {
                (
                    &tr("OptionsDialog", "Rotate API key"),
                    &tr(
                        "OptionsDialog",
                        "Rotate this API key? The current key will immediately stop working and a new key will be \
        generated.",
                    ),
                )
            };
            options.change_api_key(title, text, true);
        });
        on("delete-api-key", |options| {
            let text = &tr("OptionsDialog", "Delete this API key? The current key will immediately stop working.");
            options.change_api_key(&tr("OptionsDialog", "Delete API key"), text, false);
        });
        self.window.insert_action_group("options", Some(&actions));
    }

    /// The key changes at once, whether or not the user applies the rest.
    fn change_api_key(&self, title: &str, text: &str, is_wanted: bool) {
        const YES: i32 = 1;
        // Upstream has these from Qt, but other parts of it have the same words.
        let answers = [tr("PropertiesWidget", "No"), tr("PropertiesWidget", "Yes")];
        let answers = answers.each_ref().map(|answer| &**answer);
        let question = AlertDialog::builder().message(title).detail(text).buttons(answers).modal(true);
        let question = question.cancel_button(0).default_button(0).build();
        let (window, field) = (self.window.clone(), self.web.api_key.clone());
        let OptionsEngine { preferences, runtime, .. } = self.engine.clone();
        glib::spawn_future_local(async move {
            if question.choose_future(Some(&window)).await != Ok(YES) {
                return;
            }
            let renewed = runtime.spawn(async move { preferences.renew_api_key(is_wanted).await });
            if let Ok(Ok(key)) = renewed.await {
                field.set(key);
            }
        });
    }

    fn reload_filter(self: &Rc<Self>) {
        let (file, core, window) =
            (self.filter_file.text().trim().into(), self.engine.core.clone(), self.window.clone());
        window.set_cursor_from_name(Some("wait"));
        glib::spawn_future_local(async move {
            let rules = core.reload_ip_filter(file).await;
            window.set_cursor(None);
            if let Some(rules) = rules {
                let text = tr_as(
                    "OptionsDialog",
                    "Successfully parsed the provided IP filter: %1 rules were applied.",
                    "%1 is a number",
                );
                let text = fill(&text, &[&rules.to_string()]);
                warn(&window, &tr("OptionsDialog", "Successfully refreshed"), &text);
            }
        });
    }

    fn edit_bans(self: &Rc<Self>) {
        let texts = Texts {
            title: tr("BanListOptionsDialog", "List of banned IP addresses"),
            add: tr("BanListOptionsDialog", "Ban IP"),
            delete: tr("BanListOptionsDialog", "Delete"),
            example: "".into(),
            known: tr("BanListOptionsDialog", "The entered IP is already banned."),
            name: "BanListOptionsDialog",
        };
        let bans = self.engine.core.settings().banned_addresses();
        let (core, changed) = (self.engine.core.clone(), self.fields.changed());
        edit_entries(&self.window, &self.settings, texts, bans, parse_ban, move |bans| {
            let (core, settings) = (core.clone(), core.settings().clone());
            let change = move |session: &mut Session| {
                settings.set_banned_addresses(&bans);
                session.apply_settings();
            };
            glib::spawn_future_local(async move { core.call(change).await });
            changed();
        });
    }

    /// They count once the user applies the options.
    fn edit_subnets(self: &Rc<Self>) {
        let texts = Texts {
            title: tr("IPSubnetWhitelistOptionsDialog", "List of whitelisted IP subnets"),
            add: tr("IPSubnetWhitelistOptionsDialog", "Add subnet"),
            delete: tr("IPSubnetWhitelistOptionsDialog", "Delete"),
            example: tr("IPSubnetWhitelistOptionsDialog", "Example: 172.17.32.0/24, fdff:ffff:c8::/40"),
            // Upstream adds it a second time.
            known: "The entered subnet is already in the list.".into(),
            name: "IPSubnetWhitelistOptionsDialog",
        };
        let saved = self.settings.get(SUBNETS, Vec::<String>::new());
        let subnets = saved.iter().filter_map(|subnet| normal_subnet(subnet.trim())).collect();
        let (settings, changed) = (Arc::clone(&self.settings), self.fields.changed());
        edit_entries(&self.window, &self.settings, texts, subnets, normal_subnet, move |subnets| {
            settings.set(SUBNETS, &subnets);
            changed();
        });
    }
}
