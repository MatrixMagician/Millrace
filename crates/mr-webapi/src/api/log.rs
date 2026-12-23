//! Ported from upstream's `logcontroller.cpp`.

use mr_core::LogKind;
use serde_json::{Value, json};

use super::{Context, Request, Result, parse, unknown_action};

pub fn run(action: &str, context: &Context, request: &Request) -> Result {
    match action {
        "main" => Ok(messages(context, request).into()),
        "peers" => Ok(peers(context, request).into()),
        _ => unknown_action(),
    }
}

/// `None` asks for everything.
fn last_known_id(request: &Request) -> Option<u64> {
    parse::int(request.text("last_known_id")).and_then(|id| u64::try_from(id).ok())
}

fn messages(context: &Context, request: &Request) -> Value {
    let is_wanted = |kind| {
        let name = match kind {
            LogKind::Normal => "normal",
            LogKind::Info => "info",
            LogKind::Warning => "warning",
            LogKind::Critical => "critical",
        };
        request.flag(name).unwrap_or(true)
    };
    let messages = context.config.log.since(last_known_id(request));
    let messages = messages.into_iter().filter(|message| is_wanted(message.kind)).map(|message| {
        json!({
            "id": message.id,
            "timestamp": message.unix_seconds,
            "type": message.kind as i32,
            "message": message.text,
        })
    });
    messages.collect()
}

fn peers(context: &Context, request: &Request) -> Value {
    let peers = context.config.log.peers_since(last_known_id(request)).into_iter().map(|peer| {
        json!({
            "id": peer.id,
            "timestamp": peer.unix_seconds,
            "ip": peer.address,
            "blocked": peer.blocked,
            "reason": peer.reason,
        })
    });
    peers.collect()
}
