//! The dialogs in German.

use super::{
    AddDialog, AddOptions, AddParams, Arc, CheckButton, ColumnView, ColumnViewColumn, Contents, Entry, FileList, Label,
    MainWindow, Outcome, Priority, SessionSettings, StringObject, Widget, Window, all, click, dialog, find, find_check,
    language, settings, torrent, view, wait_for, window_with,
};
use gtk4::gio::prelude::*;
use gtk4::prelude::*;

fn has_text(window: &Window, text: &str) -> bool {
    find::<Label>(window.upcast_ref(), &|label: &Label| label.text() == text).is_some()
}

fn columns(table: &ColumnView) -> Vec<ColumnViewColumn> {
    table.columns().iter::<ColumnViewColumn>().flatten().collect()
}

fn column_titles(table: &ColumnView) -> Vec<String> {
    columns(table).iter().filter_map(ColumnViewColumn::title).map(Into::into).collect()
}

pub fn the_dialogs_speak_the_language_of_the_user() -> Outcome {
    language::in_language("de", "the_dialogs_speak_the_language_of_the_user", || {
        the_small_dialogs()?;
        the_files()?;
        the_add_dialog()
    })
}

fn the_small_dialogs() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let session = SessionSettings::new(Arc::clone(&settings), "/downloads".into());
    let main = MainWindow::new(Arc::clone(&settings), session, |_| ());
    main.window.present();
    main.update(&view(vec![torrent(1, |_| ()), torrent(2, |_| ())]));
    let open = |action: &str, title: &str| -> Result<Window, Box<dyn std::error::Error>> {
        main.window.activate_action(&format!("win.{action}"), None)?;
        Ok(wait_for(title, || dialog(title))?)
    };

    main.list().table.model().ok_or("no model")?.select_all();
    let removal = open("remove", "Torrent(s) entfernen")?;
    assert!(has_text(&removal, "Sollen diese 2 Torrents wirklich von der Übertragungsliste gelöscht werden?"));
    // The button follows the choice.
    find::<CheckButton>(removal.upcast_ref(), &|_| true).ok_or("no choice")?.set_active(true);
    click(&removal, "Torrent und Inhalte entfernen")?;

    let category = open("add-category", "Eigenschaften der Torrent-Kategorie")?;
    assert!(has_text(&category, "Standard (Irgendeine Begrenzungen einhalten)"));
    category.close();
    let statistics = open("statistics", "Statistiken ")?;
    assert!(has_text(&statistics, "Latenz für Anforderung:"));
    click(&statistics, "Schließen")?;

    // The program has its own name, but the credit names the one that it follows.
    let about = open("about", "Über Millrace")?;
    let mut texts = Vec::new();
    all::<Label>(about.upcast_ref(), &mut texts);
    let credit = "Copyright © 2006-2026 - Das qBittorrent Projekt";
    assert!(texts.iter().any(|label| label.text().ends_with(credit)), "no credit");
    about.close();
    main.window.destroy();
    Ok(())
}

fn the_files() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let list = FileList::new(Arc::clone(&settings), || ());
    let window = Window::builder().child(&list.widget).default_width(600).default_height(400).build();
    window.present();
    let files = ["t/a", "t/sub/b", "t/sub/c", "t/sub/d"];
    list.set_contents(Contents::new(files.map(|path| (path.into(), 1, Priority::Normal))));
    assert_eq!(column_titles(&list.table), ["Name", "Gesamtgröße", "Download-Priorität"]);
    // The layout goes by a name of its own, which stays the same in every language.
    let ids: Vec<_> = columns(&list.table).iter().filter_map(ColumnViewColumn::id).collect();
    assert_eq!(ids, ["Name", "Size", "Priority"]);
    list.set_all(Priority::Ignored);
    wait_for("the priority", || has_text(&window, "Nicht herunterladen").then_some(()))?;

    list.table.model().ok_or("no model")?.select_item(1, true);
    list.table.activate_action("files.batch-rename", None)?;
    let batch = wait_for("the dialog", || dialog("Inhalt von Torrent verwalten"))?;
    let table = find::<ColumnView>(batch.upcast_ref(), &|_| true).ok_or("no table")?;
    assert_eq!(column_titles(&table), ["Index", "Pfad"]);
    find::<Entry>(batch.upcast_ref(), &|_| true).ok_or("no common path")?.set_text("/new");
    click(&batch, "Apply")?;
    let is_plural = |label: &Label| label.text().ends_with("\nEs gibt noch 2 Umbenennungsfehler.");
    let count = || {
        let windows = Window::list_toplevels().into_iter().filter_map(|window| window.downcast::<Window>().ok());
        windows.filter_map(|window| find::<Label>(window.upcast_ref::<Widget>(), &is_plural)).next()
    };
    wait_for("the number of errors", count)?;
    assert!(window_with("Fehler beim Umbenennen").is_some());
    Ok(())
}

fn the_add_dialog() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let session = SessionSettings::new(Arc::clone(&settings), "/downloads".into());
    let magnet = AddParams::from_magnet("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567")?;
    let options = AddOptions::default();
    let dialog = AddDialog::new(None, settings, session, Arc::default(), magnet.into(), options, |_, _| ());
    dialog.window.present();
    assert_eq!(dialog.window.title().as_deref(), Some("Magnet-Link"));
    find_check(&dialog.window, "Torrent starten")?;
    let is_size = |label: &Label| label.text().contains(" (Freier Speicher auf Platte: ");
    find::<Label>(dialog.window.upcast_ref(), &is_size).ok_or("no size")?;
    let is_condition = |choice: &gtk4::DropDown| {
        let items = choice
            .model()
            .into_iter()
            .flat_map(|model| model.iter::<gtk4::glib::Object>().flatten().collect::<Vec<_>>());
        items.filter_map(|item| item.downcast::<StringObject>().ok()).any(|item| item.string() == "Dateien überprüft")
    };
    find::<gtk4::DropDown>(dialog.window.upcast_ref(), &is_condition).ok_or("no condition")?;
    click(&dialog.window, "Alle wählen")?;
    dialog.window.close();
    Ok(())
}
