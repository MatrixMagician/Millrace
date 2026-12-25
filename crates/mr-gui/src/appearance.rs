//! Applies the look that the user chose when the program starts. Ported from upstream's `uithememanager.cpp`.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{
    CssProvider, Label, STYLE_PROVIDER_PRIORITY_APPLICATION, Settings, Window, gdk,
    style_context_add_provider_for_display, style_context_remove_provider_for_display,
};
use mr_config::{SettingsStore, Utf8PathBuf};

use crate::theme::{Mode, Theme};
use crate::{icons, pieces_bar, theme_style};

const COLOR_SCHEME: &str = "Appearance/ColorScheme";
pub const USES_THEME: &str = "Preferences/General/UseCustomUITheme";
pub const THEME: &str = "Preferences/General/CustomUIThemePath";
const USES_SYSTEM_ICONS: &str = "Preferences/Advanced/useSystemIconTheme";

thread_local! {
    /// The rules of the theme that is in use.
    static RULES: RefCell<Vec<CssProvider>> = RefCell::default();
}

/// Applies the theme in place of the one before. Widgets that exist already keep their icons. Returns what to warn of.
pub fn apply_theme(settings: &SettingsStore) -> Vec<String> {
    let path = Utf8PathBuf::from(settings.get(THEME, String::new()));
    let custom = Some(path.as_path()).filter(|path| settings.get(USES_THEME, false) && !path.as_str().is_empty());
    let (theme, mut warnings) = Theme::load(settings.folder(), custom);
    let rules = [0, 1, 2].map(|_| CssProvider::new());
    if let Some(display) = gdk::Display::default() {
        for old in RULES.replace(rules.to_vec()) {
            style_context_remove_provider_for_display(&display, &old);
        }
        for (priority, rules) in (STYLE_PROVIDER_PRIORITY_APPLICATION + 1..).zip(&rules) {
            style_context_add_provider_for_display(&display, rules, priority);
        }
    }
    let [palette, colors, sheet] = rules;
    palette.load_from_string(&theme_style::palette(&theme));
    // The palette can turn a light window into a dark one.
    let mode = mode();
    colors.load_from_string(&theme_style::colors(&theme, mode));
    pieces_bar::set_partial_color(theme.changed_color("PiecesBar.PartialPiece", mode));
    if let Some(path) = theme.style_sheet() {
        let errors = Rc::<RefCell<Vec<String>>>::default();
        let found = Rc::clone(&errors);
        sheet.connect_parsing_error(move |_, section, error| {
            let line = section.start_location().lines() + 1;
            found.borrow_mut().push(format!("Failed to load custom theme style sheet. Line {line}: {error}"));
        });
        sheet.load_from_path(&path);
        warnings.append(&mut errors.borrow_mut());
    }
    if let Err(error) = icons::choose(&theme, mode, settings.get(USES_SYSTEM_ICONS, false)) {
        warnings.push(format!("Failed to load the icons of the UI theme. Reason: {error}"));
    }
    warnings
}

/// Anything but the two schemes leaves the choice to the desktop.
pub fn apply_color_scheme(settings: &SettingsStore) {
    let Some(gtk) = Settings::default() else { return };
    match settings.get(COLOR_SCHEME, String::new()).as_str() {
        "Light" => gtk.set_gtk_application_prefer_dark_theme(false),
        "Dark" => gtk.set_gtk_application_prefer_dark_theme(true),
        _ => gtk.reset_property("gtk-application-prefer-dark-theme"),
    }
}

/// Whether windows have light text now. The desktop can have a dark theme without telling so in a setting, and no
/// window has to be open for this.
pub fn mode() -> Mode {
    let label = Label::new(None);
    let window = Window::builder().child(&label).build();
    let text = label.color();
    window.destroy();
    if text.red() + text.green() + text.blue() >= 1.5 { Mode::Dark } else { Mode::Light }
}
