//! How many downloads run against one host at a time, the limit of the `QNetworkAccessManager`
//! that upstream's `src/base/net/downloadmanager.cpp` uses.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use reqwest::Url;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

const PER_HOST: usize = 6;

type Host = (String, Option<u16>);

#[derive(Clone, Default)]
pub(crate) struct HostLimits(Arc<Mutex<HashMap<Host, Arc<Semaphore>>>>);

impl HostLimits {
    /// Waits for a free place. `None` only if the semaphore were closed, which it never is.
    pub async fn enter(&self, url: &Url) -> Option<OwnedSemaphorePermit> {
        let host = (url.host_str().unwrap_or_default().to_owned(), url.port_or_known_default());
        let places = {
            let mut hosts = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(hosts.entry(host).or_insert_with(|| Arc::new(Semaphore::new(PER_HOST))))
        };
        places.acquire_owned().await.ok()
    }
}
