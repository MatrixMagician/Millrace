//! Lua plugins. Ported from upstream's `src/base/plugins`.
//!
//! Every Lua state lives on one thread. A plugin that changes a torrent waits for the session there. The
//! session never waits for a plugin.

mod api;
mod engine;
mod plugin;
#[cfg(test)]
mod tests;

use std::io;
use std::sync::Arc;
use std::thread;

use mr_config::{Profile, Utf8PathBuf};
use mr_core::Event;
use tokio::runtime::Handle;
use tokio::select;
use tokio::sync::{mpsc, oneshot, watch};

pub use api::Services;
pub use engine::PluginInfo;
pub use plugin::Version;

use crate::engine::Engine;

const ENDED: &str = "The plugins have ended.";

enum Request {
    Run(Box<dyn FnOnce(&mut Engine) + Send>),
    Stop,
}

/// Access to the plugins from any task. Cheap to clone.
#[derive(Clone)]
pub struct Plugins {
    requests: mpsc::UnboundedSender<Request>,
    list: watch::Receiver<Vec<PluginInfo>>,
}

impl Plugins {
    /// Loads the plugins once the saved torrents are back. It needs a `tokio` runtime.
    pub fn start(services: Services, profile: Arc<Profile>) -> io::Result<Self> {
        let (sender, requests) = mpsc::unbounded_channel();
        let (publisher, list) = watch::channel(Vec::new());
        let runtime = Handle::current();
        thread::Builder::new()
            .name("plugins".to_owned())
            .spawn(move || run(Engine::new(services.clone(), &profile), &services, requests, &publisher, &runtime))?;
        Ok(Self { requests: sender, list })
    }

    /// The plugins now and after every change, without waiting for one that runs.
    pub fn subscribe(&self) -> watch::Receiver<Vec<PluginInfo>> {
        self.list.clone()
    }

    pub async fn set_enabled(&self, id: String, is_enabled: bool) {
        self.call(move |engine| engine.set_enabled(&id, is_enabled)).await;
    }

    /// Runs the `invoke` function of an enabled plugin.
    pub async fn invoke(&self, id: String) {
        self.call(move |engine| engine.invoke(&id)).await;
    }

    /// Installs or updates a plugin. The error is a text for the user.
    pub async fn install(&self, path: Utf8PathBuf) -> Result<PluginInfo, String> {
        self.call(move |engine| engine.install(&path)).await.unwrap_or_else(|| Err(ENDED.to_owned()))
    }

    /// The error is a text for the user.
    pub async fn uninstall(&self, id: String) -> Result<(), String> {
        self.call(move |engine| engine.uninstall(&id)).await.unwrap_or_else(|| Err(ENDED.to_owned()))
    }

    async fn call<T: Send + 'static>(&self, command: impl FnOnce(&mut Engine) -> T + Send + 'static) -> Option<T> {
        let (sender, answer) = oneshot::channel();
        // Nobody may wait for the answer any more.
        self.requests.send(Request::Run(Box::new(move |engine| drop(sender.send(command(engine)))))).ok()?;
        answer.await.ok()
    }

    /// Returns once no plugin runs. The session has to run until then, because a plugin may wait for it.
    pub async fn stop(&self) {
        let _ = self.requests.send(Request::Stop);
        self.requests.closed().await;
    }
}

fn run(
    mut engine: Engine,
    services: &Services,
    mut requests: mpsc::UnboundedReceiver<Request>,
    list: &watch::Sender<Vec<PluginInfo>>,
    runtime: &Handle,
) {
    let publish = |engine: &Engine| {
        let plugins = engine.plugins();
        list.send_if_modified(|known| {
            let is_new = *known != plugins;
            *known = plugins;
            is_new
        });
    };
    // The functions of a plugin start tasks.
    let _runtime = runtime.enter();
    let mut events = services.core.subscribe();
    // The answer shows that the subscription is in place, so `Restored` is in the view or still to come.
    runtime.block_on(services.core.call(|_| ()));
    let mut is_loaded = services.core.view().is_restored;
    if is_loaded {
        engine.load();
        publish(&engine);
    }
    loop {
        let next = runtime.block_on(async {
            select! {
                biased;
                request = requests.recv() => request.map(Ok),
                event = events.recv() => event.map(Err),
            }
        });
        match next {
            None | Some(Ok(Request::Stop)) => return,
            Some(Ok(Request::Run(command))) => {
                command(&mut engine);
                publish(&engine);
            }
            Some(Err(Event::Restored)) if !is_loaded => {
                is_loaded = true;
                engine.load();
                publish(&engine);
            }
            Some(Err(event)) if is_loaded => engine.handle(&event),
            Some(Err(_)) => {}
        }
    }
}
