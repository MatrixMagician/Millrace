use std::cell::Cell;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::Receiver;

use mr_app::{Interface, Running};
use mr_desktop::{Desktop, PowerAction};
use mr_gui::{Engines, Images, Lookups, OptionsEngine, PluginEngine, RssEngine, SearchEngine};

#[derive(Default)]
struct Gui {
    desktop: Desktop,
    /// What to do with the computer once the program has ended.
    action: Rc<Cell<Option<PowerAction>>>,
}

impl Interface for Gui {
    fn open(&self) -> anyhow::Result<()> {
        Ok(mr_gui::open()?)
    }

    fn show_notice(&self, title: &str, text: &str) {
        mr_gui::show_notice(title, text);
    }

    fn show_crash(&self, signal: &str, trace: &str) {
        mr_gui::show_crash(signal, trace);
    }

    fn run(&self, running: Receiver<Running>) {
        // Without a session there is nothing to show, and the caller reports why.
        let Ok(running) = running.recv() else { return };
        let Running { core, settings, services, search_plugins, search_tabs, log, .. } = running;
        let Running { additions, runtime, shows_splash, quit, rss, cache, preferences, plugins, .. } = running;
        let images = Arc::new(Images::new(&cache, core.downloader().clone()));
        let rss = RssEngine { rss, images, log: Arc::clone(&log), runtime: runtime.clone() };
        let options = OptionsEngine { preferences, core: core.clone(), runtime: runtime.clone() };
        let plugins = PluginEngine { plugins, runtime: runtime.clone() };
        let search = SearchEngine { plugins: search_plugins, store: search_tabs, log, runtime };
        let lookups = Lookups { countries: services.countries.clone(), host_names: services.host_names.clone() };
        let engines = Engines { lookups, search, rss, options, plugins, desktop: self.desktop.clone() };
        let wanted = Rc::clone(&self.action);
        mr_gui::run(&core, settings, additions, engines, shows_splash, move |action| {
            wanted.set(action);
            // The program may be ending already.
            let _ = quit.send(());
        });
    }

    fn finish(&self, runtime: &tokio::runtime::Runtime) {
        if let Some(action) = self.action.get()
            && let Err(error) = runtime.block_on(self.desktop.run(action))
        {
            // The log has ended.
            eprintln!("The computer did not do what it should after the downloads: {error}");
        }
    }
}

fn main() -> ExitCode {
    mr_app::run("millrace", Some(&Gui::default()))
}
