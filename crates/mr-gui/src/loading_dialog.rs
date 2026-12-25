//! Shows how many of the saved torrents are back. Ported from `createStartupProgressDialog` in `src/app/application.cpp`.
//! Upstream shows its main window only after that. Here it is there already, and this one stands before it.

use std::time::Duration;

use gtk4::prelude::*;
use gtk4::{Align, Button, Label, Orientation, ProgressBar, Window, glib};

use crate::texts::tr;

/// With few torrents the dialog would only flash.
const DELAY: Duration = Duration::from_secs(1);
const PAUSE: Duration = Duration::from_millis(100);

/// Returns once `progress` gives no percentage any more. `exit` runs if the user does not want to wait.
pub async fn show_loading(parent: Window, progress: impl Fn() -> Option<u8>, exit: impl Fn() + 'static) {
    glib::timeout_future(DELAY).await;
    let mut exit = Some(exit);
    let mut dialog = None;
    while let Some(percent) = progress() {
        // A window that starts hidden stays alone until the user asks for it.
        if parent.is_visible()
            && let Some(exit) = exit.take()
        {
            dialog = Some(open(&parent, exit));
        }
        if let Some((_, bar)) = &dialog {
            bar.set_fraction(f64::from(percent) / 100.0);
        }
        glib::timeout_future(PAUSE).await;
    }
    if let Some((window, _)) = dialog {
        window.destroy();
    }
}

fn open(parent: &Window, exit: impl Fn() + 'static) -> (Window, ProgressBar) {
    let bar = ProgressBar::builder().show_text(true).build();
    let button = Button::builder().label(tr("Application", "Exit")).halign(Align::End).build();
    let content = gtk4::Box::new(Orientation::Vertical, 12);
    content.append(&Label::new(Some(&tr("Application", "Loading torrents..."))));
    content.append(&bar);
    content.append(&button);
    content.set_margin_top(12);
    content.set_margin_bottom(12);
    content.set_margin_start(12);
    content.set_margin_end(12);
    let window = Window::builder()
        .title("Millrace")
        .transient_for(parent)
        .destroy_with_parent(true)
        .resizable(false)
        .default_width(350)
        .child(&content)
        .build();
    let closing = window.downgrade();
    button.connect_clicked(move |_| {
        if let Some(window) = closing.upgrade() {
            window.close();
        }
    });
    // As in upstream, closing the dialog is the same as its button.
    window.connect_close_request(move |_| {
        exit();
        glib::Propagation::Proceed
    });
    window.present();
    (window, bar)
}
