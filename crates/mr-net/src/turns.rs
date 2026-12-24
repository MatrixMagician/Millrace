//! Hosts that get one download at a time. Ported from the sequential services in upstream's `downloadmanager.cpp`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use reqwest::Url;
use tokio::runtime::Handle;
use tokio::sync::{Mutex as Queue, OwnedMutexGuard};
use tokio::time::sleep;

type Host = (String, Option<u16>);

#[derive(Clone, Default)]
pub(crate) struct Turns(Arc<Mutex<HashMap<Host, Service>>>);

#[derive(Clone, Default)]
struct Service {
    pause: Duration,
    queue: Arc<Queue<()>>,
}

/// The next download starts one pause after this is dropped.
pub(crate) struct Turn {
    pause: Duration,
    place: Option<OwnedMutexGuard<()>>,
}

impl Turns {
    pub fn set(&self, url: &str, pause: Duration) {
        if let Ok(url) = Url::parse(url) {
            let mut services = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            services.entry(host(&url)).or_default().pause = pause;
        }
    }

    /// `None` at once for a host without turns.
    pub async fn wait(&self, url: &Url) -> Option<Turn> {
        let service = self.0.lock().unwrap_or_else(PoisonError::into_inner).get(&host(url)).cloned()?;
        let place = Some(service.queue.lock_owned().await);
        Some(Turn { pause: service.pause, place })
    }
}

fn host(url: &Url) -> Host {
    (url.host_str().unwrap_or_default().to_owned(), url.port_or_known_default())
}

impl Drop for Turn {
    fn drop(&mut self) {
        let (place, pause) = (self.place.take(), self.pause);
        // Without a runtime the program is ending, and nobody waits.
        if let Ok(runtime) = Handle::try_current().as_ref()
            && !pause.is_zero()
        {
            runtime.spawn(async move {
                sleep(pause).await;
                drop(place);
            });
        }
    }
}
