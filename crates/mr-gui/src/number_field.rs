//! A number field with a name for its least value, as `QSpinBox::specialValueText`.

use std::rc::Rc;

use gtk4::glib::Propagation;
use gtk4::prelude::*;
use gtk4::{SpinButton, SpinButtonUpdatePolicy};

/// The least value has to be the one that the name stands for.
pub fn name_least(number: &SpinButton, name: &str) {
    let least = number.range().0;
    let name: Rc<str> = name.into();
    // Other text than a number or the name brings the last value back.
    number.set_numeric(false);
    let width = i32::try_from(name.chars().count()).unwrap_or(0);
    number.set_width_chars(number.width_chars().max(width));
    number.set_update_policy(SpinButtonUpdatePolicy::IfValid);
    let typed = Rc::clone(&name);
    number.connect_input(move |number| (number.text().trim() == &*typed).then_some(Ok(least)));
    let shown = Rc::clone(&name);
    number.connect_output(move |number| {
        if number.value() > least {
            return Propagation::Proceed;
        }
        if number.text() != &*shown {
            number.set_text(&shown);
        }
        Propagation::Stop
    });
    if number.value() <= least {
        number.set_text(&name);
    }
}
