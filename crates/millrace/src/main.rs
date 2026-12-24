use std::process::ExitCode;
use std::sync::mpsc::Receiver;

use mr_app::{Interface, Running};
use mr_gui::Lookups;

struct Gui;

impl Interface for Gui {
    fn open(&self) -> anyhow::Result<()> {
        Ok(mr_gui::open()?)
    }

    fn show_notice(&self, title: &str, text: &str) {
        mr_gui::show_notice(title, text);
    }

    fn run(&self, running: Receiver<Running>) {
        // Without a session there is nothing to show, and the caller reports why.
        let Ok(Running { core, settings, services, additions, runtime, shows_splash, quit }) = running.recv() else {
            return;
        };
        let lookups = Lookups { countries: services.countries.clone(), host_names: services.host_names.clone() };
        mr_gui::run(&core, settings, additions, runtime, lookups, shows_splash, move || {
            // The program may be ending already.
            let _ = quit.send(());
        });
    }
}

fn main() -> ExitCode {
    mr_app::run("millrace", Some(&Gui))
}
