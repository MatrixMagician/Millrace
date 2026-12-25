//! Tests of the feeds that need more of the program than the feeds themselves.

use super::dialogs::with_program;
use super::*;

fn shown_label(main: &MainWindow, text: &str) -> Result<Label, String> {
    let is_wanted = |label: &Label| label.is_mapped() && label.text() == text;
    wait_for(text, || find::<Label>(main.window.upcast_ref(), &is_wanted))
}

pub fn the_warning_about_feeds_opens_the_options() -> Outcome {
    let folder = tempfile::tempdir()?;
    with_program(&folder, |program| {
        let main = &program.main;
        main.offer_rss(program.rss.clone());
        main.window.activate_action("win.show-rss", None)?;
        let text = "Fetching of RSS feeds is disabled now! You can enable it in application settings.";
        let warning = shown_label(main, text)?;
        assert!(warning.label().contains("<a href=\"options\">"), "{}", warning.label());
        assert!(warning.emit_by_name::<bool>("activate-link", &[&"options"]));
        let options = wait_for("the options", || dialog("Preferences"))?;
        let pages = find::<ListBox>(options.upcast_ref(), &|_| true).ok_or("no list of pages")?;
        assert_eq!(pages.selected_row().map(|row| row.index()), Some(6));
        Ok(click(&options, "Cancel")?)
    })
}

pub fn the_feeds_keep_their_order() -> Outcome {
    let folder = tempfile::tempdir()?;
    with_program(&folder, |program| {
        for name in ["one", "two"] {
            program.rss.with(|rss| rss.add_folder(name))?;
        }
        let is_descending = |main: &MainWindow| -> Result<bool, Box<dyn std::error::Error>> {
            main.offer_rss(program.rss.clone());
            main.window.activate_action("win.show-rss", None)?;
            pause()?;
            let height = |text: &str| -> Result<f32, String> {
                let bounds = shown_label(main, text)?.compute_bounds(&main.window);
                Ok(bounds.ok_or("not in the window")?.y())
            };
            Ok(height("one  (0)")? > height("two  (0)")?)
        };
        assert!(!is_descending(&program.main)?);
        let header = shown_label(&program.main, "RSS feeds")?.ancestor(Button::static_type());
        header.and_downcast::<Button>().ok_or("no header")?.emit_clicked();

        // The next window stands for the next start.
        let session = SessionSettings::new(Arc::clone(&program.settings), "/downloads".into());
        let next = MainWindow::new(Arc::clone(&program.settings), session, |_| ());
        next.window.present();
        let is_kept = is_descending(&next);
        next.window.destroy();
        assert!(is_kept?);
        Ok(())
    })
}
