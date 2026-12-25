use std::process::ExitCode;
use std::sync::Arc;
use std::sync::mpsc::Receiver;

use mr_app::{Interface, Running};
use mr_gui::{Engines, Images, Lookups, OptionsEngine, PluginEngine, RssEngine, SearchEngine};

struct Gui;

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
        let engines = Engines { lookups, search, rss, options, plugins };
        mr_gui::run(&core, settings, additions, engines, shows_splash, move || {
            // The program may be ending already.
            let _ = quit.send(());
        });
    }
}

fn main() -> ExitCode {
    mr_app::run("millrace", Some(&Gui))
}
