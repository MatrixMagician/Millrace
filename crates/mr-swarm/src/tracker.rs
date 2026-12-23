use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use anyhow::{Context, Result};

use crate::http::{Request, percent_decode, serve};

/// A minimal HTTP tracker. It keeps every announced port and hands all of them out.
pub struct Tracker {
    pub url: String,
}

impl Tracker {
    pub fn start() -> Result<Self> {
        let swarms: Mutex<HashMap<Vec<u8>, Vec<u16>>> = Mutex::default();
        let address = serve(move |request| {
            let field = |name| parameter(request, name).with_context(|| format!("announce without {name}"));
            let port: u16 = String::from_utf8(field("port")?)?.parse()?;
            let mut swarms = swarms.lock().unwrap_or_else(PoisonError::into_inner);
            let ports = swarms.entry(field("info_hash")?).or_default();
            ports.retain(|known| *known != port);
            if parameter(request, "event").as_deref() != Some(b"stopped") {
                ports.push(port);
            }
            let peers: Vec<u8> =
                ports.iter().flat_map(|port| [&[127, 0, 0, 1][..], &port.to_be_bytes()].concat()).collect();
            Ok([format!("d8:intervali2e12:min intervali1e5:peers{}:", peers.len()).as_bytes(), &peers, b"e"].concat())
        })?;
        Ok(Self { url: format!("http://{address}/announce") })
    }
}

fn parameter(request: &Request, name: &str) -> Option<Vec<u8>> {
    let mut pairs = request.query.split('&').filter_map(|pair| pair.split_once('='));
    pairs.find(|(key, _)| *key == name).map(|(_, value)| percent_decode(value))
}
