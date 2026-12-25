//! The speed limits of the session. Ported from upstream's `speedlimitdialog.cpp`.

use std::sync::Arc;

use gtk4::prelude::*;
use gtk4::{Grid, Orientation, Scale, SpinButton, Window};
use mr_config::SettingsStore;
use mr_core::SessionSettings;

use crate::add_dialog::framed;
use crate::dialogs::{add_buttons, new_dialog};
use crate::number_field::name_least;
use crate::option_fields::{Numbers, spin_button};
use crate::option_pages::{label, with_unit};
use crate::saved_size::keep_size;
use crate::texts::tr;

/// In KiB/s. A higher limit makes its slider longer.
const SLIDER_END: i32 = 10_000;
const HIGHEST: i32 = 2_000_000;

/// New limits in bytes per second, where 0 means none. Those that the user did not change are `None`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpeedLimits {
    pub is_alternative: bool,
    pub download: Option<i32>,
    pub upload: Option<i32>,
}

/// `on_accept` runs for each pair with a change.
pub fn edit_speed_limits(
    parent: &Window,
    settings: &Arc<SettingsStore>,
    session: &SessionSettings,
    on_accept: impl Fn(SpeedLimits) + 'static,
) {
    let (window, content) = new_dialog(parent, &tr("SpeedLimitDialog", "Global Speed Limits"));
    keep_size(&window, settings, "SpeedLimitDialog", (480, 320));
    let mut pairs = Vec::new();
    for (is_alternative, title) in
        [(false, &tr("SpeedLimitDialog", "Speed limits")), (true, &tr("SpeedLimitDialog", "Alternative speed limits"))]
    {
        let (download, upload) = session.speed_limits(is_alternative);
        let grid = Grid::builder().row_spacing(6).column_spacing(6).build();
        let upload = limit(&grid, 0, &tr("SpeedLimitDialog", "Upload:"), upload);
        let download = limit(&grid, 1, &tr("SpeedLimitDialog", "Download:"), download);
        content.append(&framed(title, &grid));
        pairs.push((is_alternative, download, upload));
    }
    let (_, accept) = add_buttons(&window, &content, "OK");
    let closed = window.downgrade();
    accept.connect_clicked(move |_| {
        for (is_alternative, download, upload) in &pairs {
            let limits =
                SpeedLimits { is_alternative: *is_alternative, download: download.changed(), upload: upload.changed() };
            if limits.download.is_some() || limits.upload.is_some() {
                on_accept(limits);
            }
        }
        closed.upgrade().inspect(Window::close);
    });
    window.present();
}

struct Limit {
    field: SpinButton,
    before: i32,
}

impl Limit {
    fn changed(&self) -> Option<i32> {
        // What the user typed may not be taken over yet.
        self.field.update();
        let value = self.field.value_as_int();
        (value != self.before).then(|| value.saturating_mul(1024))
    }
}

fn limit(grid: &Grid, line: i32, title: &str, bytes: i32) -> Limit {
    let field = spin_button(Numbers::new(0, HIGHEST), 1.0, 0);
    field.set_width_chars(8);
    field.set_value(f64::from(bytes / 1024));
    let before = field.value_as_int();
    let slider = Scale::with_range(Orientation::Horizontal, 0.0, f64::from(SLIDER_END.max(before)), 1.0);
    slider.set_hexpand(true);
    slider.set_value(field.value());
    name_least(&field, &tr("SpeedLimitDialog", "∞"));

    let moved = field.clone();
    slider.connect_value_changed(move |slider| moved.set_value(slider.value().round()));
    let follow = slider.downgrade();
    field.connect_value_changed(move |field| {
        let Some(slider) = follow.upgrade() else { return };
        if field.value() > slider.adjustment().upper() {
            slider.adjustment().set_upper(field.value());
        }
        slider.set_value(field.value());
    });
    grid.attach(&label(title), 0, line, 1, 1);
    grid.attach(&slider, 1, line, 1, 1);
    grid.attach(&with_unit(&field, &tr("SpeedLimitDialog", " KiB/s")), 2, line, 1, 1);
    Limit { field, before }
}
