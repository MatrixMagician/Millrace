//! Ties the fields of the options to the settings. Only what the user changed is written.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::glib::Propagation;
use gtk4::prelude::*;
use gtk4::{
    CheckButton, DropDown, Entry, EventControllerScroll, EventControllerScrollFlags, Frame, PropagationPhase,
    ScrolledWindow, SpinButton, TextView, WrapMode,
};
use mr_config::SettingsStore;
use serde_json::{Map, Value};

use crate::add_dialog::{check, framed};
use crate::path_field::PathField;

/// Where a setting is.
#[derive(Clone, Copy, Debug)]
pub enum Place {
    /// A name of `app/preferences`.
    Shared(&'static str),
    /// Keys that only the window knows, with their defaults.
    Flag(&'static str, bool),
    /// The setting says the opposite of the field. The default is that of the setting.
    Not(&'static str, bool),
    Number(&'static str, i32),
    Text(&'static str, &'static str),
}

/// What a field stands for now. A field for several settings names them all, and they are written together.
type Parts = Vec<(Place, Value)>;

struct Field {
    read: Box<dyn Fn() -> Parts>,
    saved: Parts,
}

pub struct Fields {
    preferences: Map<String, Value>,
    settings: Arc<SettingsStore>,
    fields: RefCell<Vec<Field>>,
    on_change: Rc<dyn Fn()>,
}

/// The numbers that a field takes. The setting is `scale` times as large.
#[derive(Clone, Copy)]
pub struct Numbers {
    pub least: i32,
    pub most: i32,
    pub scale: i64,
}

impl Numbers {
    pub const fn new(least: i32, most: i32) -> Self {
        Self { least, most, scale: 1 }
    }

    pub const fn times(self, scale: i64) -> Self {
        Self { scale, ..self }
    }
}

impl Fields {
    /// `preferences` are those of `app/preferences`. `on_change` runs whenever the user changes a field.
    pub fn new(preferences: Map<String, Value>, settings: Arc<SettingsStore>, on_change: impl Fn() + 'static) -> Self {
        Self { preferences, settings, fields: RefCell::default(), on_change: Rc::new(on_change) }
    }

    pub fn load(&self, place: Place) -> Value {
        match place {
            Place::Shared(name) => self.preferences.get(name).cloned().unwrap_or_default(),
            Place::Flag(key, default) => self.settings.get(key, default).into(),
            Place::Not(key, default) => (!self.settings.get(key, default)).into(),
            Place::Number(key, default) => self.settings.get(key, default).into(),
            Place::Text(key, default) => self.settings.get(key, default.to_owned()).into(),
        }
    }

    pub fn flag(&self, place: Place) -> bool {
        self.load(place).as_bool().unwrap_or(false)
    }

    pub fn string(&self, place: Place) -> String {
        self.load(place).as_str().unwrap_or_default().to_owned()
    }

    /// Call it once the field shows the setting. The caller connects `changed` to the signals of the field.
    pub fn add(&self, read: impl Fn() -> Parts + 'static) {
        let saved = read();
        self.fields.borrow_mut().push(Field { read: Box::new(read), saved });
    }

    pub fn changed(&self) -> Rc<dyn Fn()> {
        Rc::clone(&self.on_change)
    }

    /// Writes the settings of the window and returns the changed preferences, which are for the caller to write.
    pub fn save(&self) -> Map<String, Value> {
        let mut preferences = Map::new();
        for field in self.fields.borrow_mut().iter_mut() {
            let parts = (field.read)();
            let is_same = parts.iter().map(|(_, value)| value).eq(field.saved.iter().map(|(_, value)| value));
            if is_same {
                continue;
            }
            for (place, value) in &parts {
                self.write(*place, value, &mut preferences);
            }
            field.saved = parts;
        }
        preferences
    }

    fn write(&self, place: Place, value: &Value, preferences: &mut Map<String, Value>) {
        match (place, value) {
            (Place::Shared(name), value) => {
                preferences.insert(name.to_owned(), value.clone());
            }
            (Place::Flag(key, _), Value::Bool(flag)) => self.settings.set(key, flag),
            (Place::Not(key, _), Value::Bool(flag)) => self.settings.set(key, &!flag),
            (Place::Number(key, _), Value::Number(number)) => {
                let number = number.as_i64().and_then(|number| i32::try_from(number).ok());
                number.inspect(|number| self.settings.set(key, number));
            }
            (Place::Text(key, _), Value::String(text)) => self.settings.set(key, text),
            // Nothing is chosen, so there is nothing to write.
            _ => {}
        }
    }

    pub fn check(&self, place: Place, label: &str) -> CheckButton {
        let field = check(label, self.flag(place));
        self.follow_check(place, &field);
        field
    }

    fn follow_check(&self, place: Place, field: &CheckButton) {
        let changed = self.changed();
        field.connect_toggled(move |_| changed());
        let read = field.clone();
        self.add(move || vec![(place, read.is_active().into())]);
    }

    /// A frame with a check button as its title. What is inside only counts while that is checked.
    pub fn group(&self, place: Place, title: &str, content: &impl IsA<gtk4::Widget>) -> (Frame, CheckButton) {
        let switch = self.check(place, title);
        let frame = framed("", content);
        frame.set_label_widget(Some(&switch));
        follow(&switch, content);
        (frame, switch)
    }

    /// The same for a title with a mnemonic.
    pub fn group_with_key(&self, place: Place, title: &str, content: &impl IsA<gtk4::Widget>) -> (Frame, CheckButton) {
        let (frame, switch) = self.group(place, title, content);
        switch.set_use_underline(true);
        (frame, switch)
    }

    pub fn number(&self, place: Place, numbers: Numbers) -> SpinButton {
        let field = spin_button(numbers, 1.0, 0);
        field.set_value((self.load(place).as_i64().unwrap_or(0) / numbers.scale) as f64);
        let (changed, read) = (self.changed(), field.clone());
        field.connect_value_changed(move |_| changed());
        self.add(move || vec![(place, (i64::from(read.value_as_int()) * numbers.scale).into())]);
        field
    }

    /// A number with a switch. The setting is -1 while that is off, and the field then shows `default`.
    pub fn limit(&self, place: Place, label: &str, numbers: Numbers, default: i32) -> (CheckButton, SpinButton) {
        let saved = self.load(place).as_i64().filter(|number| *number >= 0);
        let (switch, field) = (check(label, saved.is_some()), spin_button(numbers, 1.0, 0));
        field.set_value(saved.map_or(f64::from(default), |number| number as f64));
        self.follow_limit(place, &switch, &field, |field| field.value_as_int().into());
        (switch, field)
    }

    /// The same for the share ratio.
    pub fn ratio_limit(&self, place: Place, label: &str, default: f64) -> (CheckButton, SpinButton) {
        let saved = self.load(place).as_f64().filter(|ratio| *ratio >= 0.0);
        let (switch, field) = (check(label, saved.is_some()), spin_button(Numbers::new(0, i32::MAX), 0.05, 2));
        field.set_value(saved.unwrap_or(default));
        self.follow_limit(place, &switch, &field, |field| field.value().into());
        (switch, field)
    }

    fn follow_limit(&self, place: Place, switch: &CheckButton, field: &SpinButton, value: fn(&SpinButton) -> Value) {
        follow(switch, field);
        let (toggled, changed) = (self.changed(), self.changed());
        switch.connect_toggled(move |_| toggled());
        field.connect_value_changed(move |_| changed());
        let (switch, field) = (switch.clone(), field.clone());
        self.add(move || vec![(place, if switch.is_active() { value(&field) } else { Value::from(-1) })]);
    }

    /// Each choice has a title and the value of its setting. An unknown value leaves the field empty.
    pub fn choice<S: AsRef<str>, T: Clone + Into<Value>>(&self, place: Place, choices: &[(S, T)]) -> DropDown {
        self.choice_from(place, choices, self.load(place))
    }

    /// The same, with `shown` selected at first instead of the setting.
    pub fn choice_from<S: AsRef<str>, T: Clone + Into<Value>>(
        &self,
        place: Place,
        choices: &[(S, T)],
        shown: Value,
    ) -> DropDown {
        let values: Vec<Value> = choices.iter().map(|(_, value)| value.clone().into()).collect();
        let titles: Vec<_> = choices.iter().map(|(title, _)| title.as_ref()).collect();
        let field = DropDown::from_strings(&titles);
        let position = values.iter().position(|value| *value == shown).and_then(|index| u32::try_from(index).ok());
        field.set_selected(position.unwrap_or(gtk4::INVALID_LIST_POSITION));
        let (changed, read) = (self.changed(), field.clone());
        field.connect_selected_notify(move |_| changed());
        self.add(move || vec![(place, values.get(read.selected() as usize).cloned().unwrap_or_default())]);
        field
    }

    pub fn text(&self, place: Place) -> Entry {
        let field = Entry::builder().text(self.string(place)).hexpand(true).build();
        self.follow_entry(place, &field, |text| text);
        field
    }

    /// Without the spaces at its ends.
    pub fn trimmed(&self, place: Place) -> Entry {
        let field = Entry::builder().text(self.string(place)).hexpand(true).build();
        self.follow_entry(place, &field, str::trim);
        field
    }

    pub fn path(&self, place: Place, field: PathField) -> PathField {
        field.entry.set_text(&self.string(place));
        self.follow_entry(place, &field.entry, str::trim);
        field
    }

    fn follow_entry(&self, place: Place, field: &Entry, clean: fn(&str) -> &str) {
        let (changed, read) = (self.changed(), field.clone());
        field.connect_changed(move |_| changed());
        self.add(move || vec![(place, clean(&read.text()).into())]);
    }

    pub fn lines(&self, place: Place) -> (ScrolledWindow, TextView) {
        let field = TextView::builder().wrap_mode(WrapMode::None).build();
        field.buffer().set_text(&self.string(place));
        let (changed, buffer) = (self.changed(), field.buffer());
        buffer.connect_changed(move |_| changed());
        self.add(move || {
            let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
            vec![(place, text.as_str().into())]
        });
        let frame = ScrolledWindow::builder().child(&field).has_frame(true).min_content_height(110).build();
        (frame, field)
    }
}

/// `target` can only be used while `switch` is on.
pub fn follow(switch: &CheckButton, target: &impl IsA<gtk4::Widget>) {
    switch.bind_property("active", target.as_ref(), "sensitive").sync_create().build();
}

/// The wheel does nothing here, or scrolling through a page would change what the pointer passes.
pub fn spin_button(numbers: Numbers, step: f64, digits: u32) -> SpinButton {
    let field = SpinButton::with_range(f64::from(numbers.least), f64::from(numbers.most), step);
    field.set_digits(digits);
    let wheel = EventControllerScroll::new(EventControllerScrollFlags::BOTH_AXES);
    wheel.set_propagation_phase(PropagationPhase::Capture);
    wheel.connect_scroll(|_, _, _| Propagation::Stop);
    field.add_controller(wheel);
    field
}
