//! The dialog that shows while the saved torrents come back.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{ProgressBar, Window, glib};
use mr_gui::show_loading;

use super::{Outcome, click, dialog, find, language, pause, wait_for};

pub fn the_user_sees_how_many_torrents_are_back() -> Outcome {
    language::in_language("de", "the_user_sees_how_many_torrents_are_back", || {
        let parent = Window::builder().title("parent").build();
        let (percent, exits) = (Rc::new(Cell::new(Some(5))), Rc::new(Cell::new(0)));
        let ends = Rc::new(Cell::new(0));
        let follow = || {
            let (percent, exits) = (Rc::clone(&percent), Rc::clone(&exits));
            let exit = move || exits.set(exits.get() + 1);
            let (loading, ends) = (show_loading(parent.clone(), move || percent.get(), exit), Rc::clone(&ends));
            glib::spawn_future_local(async move {
                loading.await;
                ends.set(ends.get() + 1);
            })
        };
        let shown = || dialog("Millrace");
        let gone = || shown().is_none().then_some(());
        let ended = |count: i32| (ends.get() == count).then_some(());

        // Nothing shows for a short restore, nor without the window that it belongs to.
        follow();
        percent.set(None);
        wait_for("the end of a short restore", || ended(1))?;
        assert!(shown().is_none());
        percent.set(Some(5));
        follow();
        for _ in 0..5 {
            pause()?;
        }
        assert!(shown().is_none());

        parent.present();
        let window = wait_for("the dialog", shown)?;
        let bar = find::<ProgressBar>(window.upcast_ref(), &|_| true).ok_or("no bar")?;
        wait_for("5 %", || (bar.fraction() == 0.05).then_some(()))?;
        percent.set(Some(60));
        wait_for("60 %", || (bar.fraction() == 0.6).then_some(()))?;
        percent.set(None);
        wait_for("its end", gone)?;
        wait_for("the end of the restore", || ended(2))?;
        assert_eq!(exits.get(), 0);

        // Who does not want to wait can leave. The dialog does not come back while the program ends.
        percent.set(Some(7));
        let left = follow();
        click(&wait_for("the dialog", shown)?, "Beenden")?;
        wait_for("its end", gone)?;
        pause()?;
        assert!(shown().is_none());
        assert_eq!(exits.get(), 1);
        left.abort();
        parent.destroy();
        Ok(())
    })
}
