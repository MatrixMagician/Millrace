//! A number field with a name for 0, as `QSpinBox::specialValueText`.

use gtk4::glib::Propagation;
use gtk4::prelude::*;
use gtk4::{SpinButton, SpinButtonUpdatePolicy};

pub fn name_zero(number: &SpinButton, name: &'static str) {
    // Other text than a number or the name brings the last value back.
    number.set_numeric(false);
    let width = i32::try_from(name.chars().count()).unwrap_or(0);
    number.set_width_chars(number.width_chars().max(width));
    number.set_update_policy(SpinButtonUpdatePolicy::IfValid);
    number.connect_input(move |number| (number.text().trim() == name).then_some(Ok(0.0)));
    number.connect_output(move |number| {
        if number.value() > 0.0 {
            return Propagation::Proceed;
        }
        if number.text() != name {
            number.set_text(name);
        }
        Propagation::Stop
    });
    number.set_text(name);
}
