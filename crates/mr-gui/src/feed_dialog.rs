//! Asks for the address of an RSS feed. Ported from upstream's `rssfeeddialog.cpp`.

use gtk4::prelude::*;
use gtk4::{Entry, Grid, Label, SpinButton, Window};

use crate::dialogs::{add_buttons, new_dialog};
use crate::number_field::name_least;
use crate::texts::tr;

/// `on_accept` gets the address and the time between two updates in seconds. The dialog closes once it returns true.
pub fn ask_for_feed(
    parent: &Window,
    url: &str,
    refresh_interval: u64,
    on_accept: impl Fn(&Window, &str, u64) -> bool + 'static,
) {
    let (window, content) = new_dialog(parent, &tr("RSSFeedDialog", "RSS Feed Options"));
    let entry = Entry::builder().hexpand(true).width_chars(50).activates_default(true).build();
    let interval = SpinButton::with_range(0.0, f64::from(i32::MAX), 1.0);
    name_least(&interval, &tr("RSSFeedDialog", "Default"));
    interval.set_value(refresh_interval as f64);
    let line = gtk4::Box::builder().spacing(6).build();
    line.append(&interval);
    line.append(&Label::new(Some(tr("RSSFeedDialog", " sec").trim_start())));
    let grid = Grid::builder().row_spacing(6).column_spacing(6).build();
    for (title, row) in [(tr("RSSFeedDialog", "URL:"), 0), (tr("RSSFeedDialog", "Refresh interval:"), 1)] {
        grid.attach(&Label::builder().label(title).xalign(0.0).build(), 0, row, 1, 1);
    }
    grid.attach(&entry, 1, 0, 1, 1);
    grid.attach(&line, 1, 1, 1, 1);
    content.append(&grid);
    let (_, accept) = add_buttons(&window, &content, "OK");
    window.set_default_widget(Some(&accept));
    let button = accept.clone();
    accept.set_sensitive(false);
    entry.connect_changed(move |entry| button.set_sensitive(!entry.text().trim().is_empty()));
    entry.set_text(url);
    let (typed, asking) = (entry.clone(), window.downgrade());
    accept.connect_clicked(move |_| {
        let Some(window) = asking.upgrade() else { return };
        // The field only allows whole numbers from 0 on.
        if on_accept(&window, typed.text().trim(), interval.value() as u64) {
            window.close();
        }
    });
    window.present();
    entry.grab_focus();
}
