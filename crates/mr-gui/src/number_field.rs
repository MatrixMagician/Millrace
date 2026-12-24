//! A number field with a name for its least value, as `QSpinBox::specialValueText`.

use gtk4::glib::Propagation;
use gtk4::prelude::*;
use gtk4::{SpinButton, SpinButtonUpdatePolicy};

/// The least value has to be the one that the name stands for.
pub fn name_least(number: &SpinButton, name: &'static str) {
    let least = number.range().0;
    // Other text than a number or the name brings the last value back.
    number.set_numeric(false);
    let width = i32::try_from(name.chars().count()).unwrap_or(0);
    number.set_width_chars(number.width_chars().max(width));
    number.set_update_policy(SpinButtonUpdatePolicy::IfValid);
    number.connect_input(move |number| (number.text().trim() == name).then_some(Ok(least)));
    number.connect_output(move |number| {
        if number.value() > least {
            return Propagation::Proceed;
        }
        if number.text() != name {
            number.set_text(name);
        }
        Propagation::Stop
    });
    if number.value() <= least {
        number.set_text(name);
    }
}
