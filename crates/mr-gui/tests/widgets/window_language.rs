//! The main window in German.

use super::{
    Arc, ColumnView, ColumnViewColumn, Label, MainWindow, Outcome, SessionSettings, Widget, all, context_menu, find,
    language, menu_action, pause, settings, texts, torrent, view,
};
use gtk4::gio::prelude::*;
use gtk4::prelude::*;

pub fn the_window_speaks_the_language_of_the_user() -> Outcome {
    language::in_language("de", "the_window_speaks_the_language_of_the_user", || {
        let folder = tempfile::tempdir()?;
        let settings = settings(&folder)?;
        settings.set("Preferences/General/SpeedInTitleBar", &true);
        settings.set("Preferences/General/StatusbarFreeDiskSpaceDisplayed", &true);
        let session = SessionSettings::new(Arc::clone(&settings), "/downloads".into());
        let main = MainWindow::new(settings, session, |_| ());
        main.window.present();
        let mut session = view(vec![torrent(1, |torrent| torrent.eta = 59), torrent(2, |_| ())]);
        session.status.dht_nodes = 7;
        session.status.is_paused = true;
        session.status.free_disk_space = 2048;
        main.update(&session);
        pause()?;
        let window = main.window.upcast_ref::<Widget>();

        let bar = find::<gtk4::PopoverMenuBar>(window, &|_| true).and_then(|bar| bar.menu_model()).ok_or("no menu")?;
        let label = |index| bar.item_attribute_value(index, "label", None)?.get::<String>();
        assert_eq!(label(0).as_deref(), Some("_Datei"));
        assert!(menu_action(&bar, "Torrent-D_atei hinzufügen ...").is_some());
        // The money goes to the authors of upstream.
        assert!(menu_action(&bar, "E_ntwicklung unterstützen! (qBittorrent)").is_some());

        let (_, status) = super::section(main.sidebar(), "Status")?;
        assert_eq!(texts(&status)[..2], ["Alle (2)", "Beim Herunterladen (2)"]);
        let table = find::<ColumnView>(main.list().widget.upcast_ref(), &|_| true).ok_or("no table")?;
        let columns = table.columns();
        let titles = columns.iter::<ColumnViewColumn>().flatten().filter_map(|column| column.title());
        let titles: Vec<String> = titles.map(Into::into).collect();
        assert!(titles.contains(&"DL-Geschw.".to_owned()), "{titles:?}");
        for text in ["Übertragungen (2)", "Filtern nach:", "Allgemein", "DHT: 7 Knoten", "Wird geladen", "< 1 Min"] {
            let is_shown = |label: &Label| label.is_mapped() && label.text() == text;
            assert!(find::<Label>(window, &is_shown).is_some(), "{text}");
        }
        let title = main.window.title().unwrap_or_default();
        assert!(title.starts_with("[ANGEHALTEN] Millrace"), "{title}");

        // Tooltips show no mnemonic, and name this program.
        let mut buttons = Vec::new();
        all::<gtk4::Button>(window, &mut buttons);
        let hints: Vec<_> = buttons.iter().filter_map(|button| button.tooltip_text()).collect();
        for hint in ["Torrent-Datei hinzufügen ...", "Millrace sperren"] {
            assert!(hints.iter().any(|text| text == hint), "{hint}: {hints:?}");
        }

        main.list().table.model().ok_or("no model")?.select_all();
        let name = find::<Label>(window, &|label| label.text() == "torrent 1").ok_or("no torrent")?;
        let menu = context_menu(&main.list().table, &name)?;
        assert!(menu_action(&menu, "Entfe_rnen").is_some());
        main.window.destroy();
        Ok(())
    })
}
