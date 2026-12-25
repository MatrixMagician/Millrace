//! Hides the window in the notification area and locks it. Ported from upstream's `mainwindow.cpp`.

use std::borrow::Cow;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use gtk4::{AlertDialog, Label, PasswordEntry, Window, gdk, glib};
use mr_config::SettingsStore;
use mr_webapi::{hash_password, verify_password};

use crate::Command;
use crate::dialogs::{add_buttons, new_dialog};
use crate::texts::tr;

const START_STATE: &str = "GUI/StartUpWindowState";
const CLOSES_TO_TRAY: &str = "Preferences/General/CloseToTray";
const MINIMIZES_TO_TRAY: &str = "Preferences/General/MinimizeToTray";
const TOLD_OF_CLOSING: &str = "Preferences/General/CloseToTrayNotified";
const TOLD_OF_MINIMIZING: &str = "Preferences/General/MinimizeToTrayNotified";
const PASSWORD: &str = "Locking/password_PBKDF2";
const IS_LOCKED: &str = "Locking/locked";
const SHORTEST_PASSWORD: usize = 3;

pub struct Visibility {
    window: Window,
    settings: Arc<SettingsStore>,
    send: Rc<dyn Fn(Command)>,
    /// Whether an icon in the notification area can bring the window back.
    has_tray: Cell<bool>,
    is_locked: Cell<bool>,
    is_asking: Cell<bool>,
}

impl Visibility {
    pub fn new(window: &Window, settings: Arc<SettingsStore>, send: Rc<dyn Fn(Command)>) -> Rc<Self> {
        let is_locked = Cell::new(settings.get(IS_LOCKED, false));
        let window = window.clone();
        let this =
            Rc::new(Self { window, settings, send, has_tray: Cell::default(), is_locked, is_asking: Cell::default() });
        let weak = Rc::downgrade(&this);
        this.window.connect_realize(move |window| {
            let Some(toplevel) = window.surface().and_downcast::<gdk::Toplevel>() else { return };
            let weak = weak.clone();
            toplevel.connect_state_notify(move |toplevel| {
                if toplevel.state().contains(gdk::ToplevelState::MINIMIZED) {
                    weak.upgrade().inspect(|this| this.minimized());
                }
            });
        });
        this
    }

    pub fn has_tray(&self) -> bool {
        self.has_tray.get()
    }

    pub fn set_tray(&self, has_tray: bool) {
        self.has_tray.set(has_tray);
    }

    pub fn is_locked(&self) -> bool {
        self.is_locked.get()
    }

    /// Whether the user can look at the window.
    pub fn is_in_sight(&self) -> bool {
        let toplevel = self.window.surface().and_downcast::<gdk::Toplevel>();
        let is_minimized = toplevel.is_some_and(|top| top.state().contains(gdk::ToplevelState::MINIMIZED));
        self.window.is_visible() && !is_minimized
    }

    /// Shows the window for the first time. Without an icon a hidden window could not come back, so it is only
    /// minimized, and a lock does not count.
    pub fn start(&self) {
        let state = self.settings.get(START_STATE, "Normal".to_owned());
        let hides = match state.as_str() {
            "Hidden" => true,
            "Minimized" => self.settings.get(MINIMIZES_TO_TRAY, false),
            _ => self.is_locked.get(),
        };
        if self.has_tray.get() && hides {
            if state == "Minimized" {
                self.tell_of_minimizing();
            }
        } else if state == "Minimized" || state == "Hidden" {
            self.window.minimize();
            self.window.set_visible(true);
        } else {
            self.window.present();
        }
    }

    fn show(&self) {
        self.window.unminimize();
        self.window.present();
    }

    fn hide(&self) {
        self.window.set_visible(false);
    }

    /// Brings the window to the user, who may have to unlock it.
    pub fn activate(self: &Rc<Self>) {
        self.unlocked(|this| this.show());
    }

    pub fn toggle(self: &Rc<Self>) {
        if self.window.is_visible() {
            self.hide();
        } else {
            self.activate();
        }
    }

    /// Whether the window is now hidden instead of closed.
    pub fn close_to_tray(&self) -> bool {
        let hides = self.has_tray.get() && self.settings.get(CLOSES_TO_TRAY, true) && self.window.is_visible();
        if hides {
            self.hide();
            self.tell_once(TOLD_OF_CLOSING, tr("MainWindow", "qBittorrent is closed to tray"));
        }
        hides
    }

    fn minimized(self: &Rc<Self>) {
        let is_modal = |window: &gtk4::Widget| {
            window.downcast_ref::<Window>().is_some_and(|window| window.is_modal() && window.is_visible())
        };
        // GTK can also call a window minimized that has just been hidden.
        if !self.window.is_visible()
            || !self.has_tray.get()
            || !self.settings.get(MINIMIZES_TO_TRAY, false)
            || Window::list_toplevels().iter().any(is_modal)
        {
            return;
        }
        let weak = Rc::downgrade(self);
        // The window is still busy with the change.
        glib::idle_add_local_once(move || {
            let Some(this) = weak.upgrade() else { return };
            this.hide();
            this.tell_of_minimizing();
        });
    }

    fn tell_of_minimizing(&self) {
        self.tell_once(TOLD_OF_MINIMIZING, tr("MainWindow", "qBittorrent is minimized to tray"));
    }

    fn tell_once(&self, key: &str, title: Cow<'static, str>) {
        if !self.settings.get(key, false) {
            let text = tr("MainWindow", "This behavior can be changed in the settings. You won't be reminded again.");
            (self.send)(Command::Notify(title, text));
            self.settings.set(key, &true);
        }
    }

    pub fn lock(self: &Rc<Self>) {
        if !self.settings.get(PASSWORD, Vec::<u8>::new()).is_empty() {
            return self.lock_now();
        }
        self.set_password(Self::lock_now);
    }

    fn lock_now(self: &Rc<Self>) {
        self.set_locked(true);
        self.hide();
    }

    fn set_locked(&self, is_locked: bool) {
        self.is_locked.set(is_locked);
        self.settings.set(IS_LOCKED, &is_locked);
    }

    /// Runs `next` once there is a new password.
    pub fn set_password(self: &Rc<Self>, next: fn(&Rc<Self>)) {
        self.ask(move |this, password| {
            // As upstream counts, in units of UTF-16.
            if password.encode_utf16().count() < SHORTEST_PASSWORD {
                return this.refuse(&tr("MainWindow", "The password must be at least 3 characters long"));
            }
            this.settings.set(PASSWORD, &hash_password(password));
            next(this);
        });
    }

    pub fn clear_password(self: &Rc<Self>) {
        let question = AlertDialog::builder().message(tr("MainWindow", "Clear the password")).modal(true);
        let question = question
            .detail(tr("MainWindow", "Are you sure you want to clear the password?"))
            .buttons([tr("TransferListModel", "Yes"), tr("TransferListModel", "No")].map(Cow::into_owned));
        let question = question.default_button(1).cancel_button(1).build();
        let this = Rc::clone(self);
        glib::spawn_future_local(async move {
            if question.choose_future(Some(&this.window)).await == Ok(0) {
                this.settings.set(PASSWORD, &Vec::<u8>::new());
            }
        });
    }

    /// Runs `next`, after the user has unlocked the window if it is locked.
    pub fn unlocked(self: &Rc<Self>, next: impl Fn(&Rc<Self>) + 'static) {
        if !self.is_locked.get() {
            return next(self);
        }
        self.ask(move |this, password| {
            if !verify_password(&this.settings.get(PASSWORD, Vec::new()), password) {
                return this.refuse(&tr("MainWindow", "The password is invalid"));
            }
            this.set_locked(false);
            next(this);
        });
    }

    fn refuse(&self, reason: &str) {
        let parent = Some(&self.window).filter(|window| window.is_visible());
        AlertDialog::builder()
            .message(tr("MainWindow", "Invalid password"))
            .detail(reason)
            .modal(true)
            .build()
            .show(parent);
    }

    /// Asks for a password, but not twice at the same time.
    fn ask(self: &Rc<Self>, on_accept: impl Fn(&Rc<Self>, &str) + 'static) {
        if self.is_asking.replace(true) {
            return;
        }
        let (dialog, content) = new_dialog(&self.window, &tr("MainWindow", "UI lock password"));
        if !self.window.is_visible() {
            dialog.set_transient_for(None::<&Window>);
        }
        content
            .append(&Label::builder().label(tr("MainWindow", "Please type the UI lock password:")).xalign(0.0).build());
        let entry = PasswordEntry::builder().activates_default(true).width_chars(30).build();
        content.append(&entry);
        let (_, accept) = add_buttons(&dialog, &content, "OK");
        dialog.set_default_widget(Some(&accept));
        let (this, typed, asking) = (Rc::clone(self), entry.clone(), dialog.downgrade());
        accept.connect_clicked(move |_| {
            let password = typed.text();
            asking.upgrade().inspect(Window::close);
            on_accept(&this, &password);
        });
        let this = Rc::clone(self);
        dialog.connect_close_request(move |_| {
            this.is_asking.set(false);
            glib::Propagation::Proceed
        });
        dialog.present();
        entry.grab_focus();
    }
}
