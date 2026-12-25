//! The options in German.

use super::dialogs::{Program, with_program};
use super::*;

pub fn the_options_speak_the_language_of_the_user() -> Outcome {
    language::in_language("de", "the_options_speak_the_language_of_the_user", || {
        with_program(&tempfile::tempdir()?, use_the_options)
    })
}

fn texts_in(window: &Window) -> Vec<String> {
    let mut labels = Vec::new();
    all::<Label>(window.upcast_ref(), &mut labels);
    labels.iter().map(|label| label.text().into()).collect()
}

/// The choice that has this entry.
fn choice_with(window: &Window, entry: &str) -> Result<(DropDown, u32), String> {
    let place = |choice: &DropDown| {
        let entries = choice.model()?.iter::<glib::Object>().flatten().collect::<Vec<_>>();
        let text = |entry: &glib::Object| entry.downcast_ref::<StringObject>().map(StringObject::string);
        entries.iter().position(|found| text(found).as_deref() == Some(entry))
    };
    let choice = find::<DropDown>(window.upcast_ref(), &|choice| place(choice).is_some());
    let choice = choice.ok_or_else(|| format!("no choice with {entry}"))?;
    let index = place(&choice).and_then(|index| u32::try_from(index).ok()).unwrap_or(0);
    Ok((choice, index))
}

fn use_the_options(program: &Program) -> Outcome {
    let main = &program.main.window;
    let settings = &program.settings;
    main.activate_action("win.options", None)?;
    let window = wait_for("the options", || dialog("Einstellungen"))?;
    let texts = texts_in(&window);
    for text in [
        // Titles of pages and frames.
        "Verhalten",
        "Geschwindigkeit",
        "IP-Filterung",
        // Built from parts, with %1 and with a link.
        "Standard-Port: 465",
        "μTP-TCP Algorithmus für gemischten Modus (?)",
        "Dokumentation öffnen",
        // The space in front of a unit is gone.
        "Sek.",
    ] {
        assert!(texts.iter().any(|shown| shown == text), "no {text} in {texts:#?}");
    }
    // A mark that shows belongs to a widget that does not know of its mnemonic.
    let marked: Vec<_> = texts.iter().filter(|text| text.contains('_') && !text.contains('@')).collect();
    assert!(marked.is_empty(), "{marked:?}");
    find_check(&window, "Millrace im Benachrichtigungsbereich anzeigen")?;
    let deletes = find_check(&window, ".torrent-Datei anschließen löschen")?;
    assert!(deletes.uses_underline());

    // The pages go by names that stay the same.
    let pages = find::<ListBox>(window.upcast_ref(), &|_| true).ok_or("no list of pages")?;
    pages.select_row(pages.row_at_index(3).as_ref());
    let stack = find::<gtk4::Stack>(window.upcast_ref(), &|_| true).ok_or("no pages")?;
    assert_eq!(stack.visible_child_name().as_deref(), Some("speedometer"));

    let days = choice_with(&window, "Montag")?;
    assert_eq!((days.1, choice_with(&window, "Sonntag")?), (3, (days.0, 9)));

    // Another language counts after a restart, so the dialog stays as it is and only shows the choice.
    let language = |window: &Window| {
        let choice = choice_with(window, "Français")?.0;
        let entry = choice.selected_item().and_downcast::<StringObject>().ok_or("nothing is chosen")?;
        Ok::<_, String>((choice, entry.string()))
    };
    assert_ne!(language(&window)?.1, "Français");
    let (choice, index) = choice_with(&window, "Français")?;
    choice.set_selected(index);
    click(&window, "Apply")?;
    wait_for("the language", || (settings.get("Preferences/General/Locale", String::new()) == "fr").then_some(()))?;
    window.close();
    wait_for("the end of the options", || dialog("Einstellungen").is_none().then_some(()))?;
    main.activate_action("win.options", None)?;
    let window = wait_for("the options", || dialog("Einstellungen"))?;
    assert_eq!(language(&window)?.1, "Français");

    // The settings never see a translation.
    for (entry, key, saved) in [
        ("Dunkel", "Appearance/ColorScheme", "Dark"),
        ("Versteckt", "GUI/StartUpWindowState", "Hidden"),
        ("Metadaten erhalten", "BitTorrent/Session/TorrentStopCondition", "MetadataReceived"),
    ] {
        let (choice, index) = choice_with(&window, entry)?;
        choice.set_selected(index);
        click(&window, "Apply")?;
        wait_for(entry, || (settings.get(key, String::new()) == saved).then_some(()))?;
    }

    let filter = settings.folder().join("filter.p2p");
    std::fs::write(&filter, "bad:1.2.3.4-1.2.3.5\n")?;
    let mut entries = Vec::new();
    all::<Entry>(window.upcast_ref(), &mut entries);
    let is_filter = |entry: &&Entry| title_of(entry.upcast_ref()) == "Filterpfad (.dat, .p2p, .p2b):";
    entries.iter().find(is_filter).ok_or("no filter")?.set_text(filter.as_str());
    window.activate_action("options.reload-filter", None)?;
    dismiss_in_german("Der IP-Filter wurde erfolgreich analysiert. Es wurden 1 Regeln angewendet.")?;

    window.activate_action("options.subnets", None)?;
    wait_for("the subnets", || dialog("Liste der erlaubten IP-Subnets"))?.close();
    window.activate_action("options.customize-theme", None)?;
    wait_for("the theme", || dialog("Konfiguration UI-Thema"))?.close();
    window.close();
    main.activate_action("win.cookies", None)?;
    wait_for("the cookies", || dialog("Cookies verwalten"))?.close();
    main.activate_action("win.speed-limits", None)?;
    wait_for("the speed limits", || dialog("Globale Geschwindigkeitsbegrenzungen"))?.close();
    Ok(())
}

/// GTK names the button of an alert itself, in the language of the system.
fn dismiss_in_german(message: &str) -> Outcome {
    let alert = wait_for(message, || window_with(message))?;
    alert.close();
    Ok(wait_for("the end of the alert", || window_with(message).is_none().then_some(()))?)
}
