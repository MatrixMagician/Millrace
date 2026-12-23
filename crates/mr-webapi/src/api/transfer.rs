//! Ported from upstream's `transfercontroller.cpp`.

use mr_core::{Session, SessionStatus};
use serde_json::{Value, json};

use super::torrents::PeerAddress;
use super::{ApiError, Context, Request, Result, parse, unknown_action};

pub async fn run(action: &str, context: &Context, request: &Request) -> Result {
    let view = context.config.core.view();
    let status = &view.status;
    let alternative = status.uses_alternative_limits;
    match action {
        "info" => Ok(info(status).into()),
        "uploadLimit" => Ok(status.upload_limit.to_string().into()),
        "downloadLimit" => Ok(status.download_limit.to_string().into()),
        "speedLimitsMode" => Ok(i32::from(alternative).to_string().into()),
        "getSpeedLimits" => Ok(speed_limits(context).into()),
        "setUploadLimit" => {
            let limit = parse_limit(request)?;
            context.call(move |session| session.set_speed_limits(alternative, None, Some(limit))).await?;
            Ok(String::new().into())
        }
        "setDownloadLimit" => {
            let limit = parse_limit(request)?;
            context.call(move |session| session.set_speed_limits(alternative, Some(limit), None)).await?;
            Ok(String::new().into())
        }
        "setSpeedLimits" => set_speed_limits(context, request).await,
        "toggleSpeedLimitsMode" => use_alternative_limits(context, !alternative).await,
        "setSpeedLimitsMode" => {
            request.require(&["mode"])?;
            let invalid = || ApiError::BadParams("'mode': invalid argument".to_owned());
            let mode = parse::int(request.text("mode")).ok_or_else(invalid)?;
            use_alternative_limits(context, mode != 0).await
        }
        "banPeers" => ban_peers(context, request).await,
        "pauseSession" => Ok(context.call(Session::pause).await?.into()),
        "resumeSession" => Ok(context.call(Session::resume).await?.into()),
        _ => unknown_action(),
    }
}

fn info(status: &SessionStatus) -> Value {
    let connection = match (status.is_listening, status.has_incoming_connections) {
        (false, _) => "disconnected",
        (true, false) => "firewalled",
        (true, true) => "connected",
    };
    json!({
        "dl_info_speed": status.payload_download_rate,
        "dl_info_data": status.total_payload_download,
        "up_info_speed": status.payload_upload_rate,
        "up_info_data": status.total_payload_upload,
        "dl_rate_limit": status.download_limit,
        "up_rate_limit": status.upload_limit,
        "last_external_address_v4": status.external_ipv4,
        "last_external_address_v6": status.external_ipv6,
        "dht_nodes": status.dht_nodes,
        "connection_status": connection,
    })
}

/// The settings hold KiB.
fn speed_limits(context: &Context) -> Value {
    let limit = |name, default: i32| {
        let kib = context.config.settings.get(&format!("BitTorrent/Session/{name}"), default);
        kib.max(0).saturating_mul(1024)
    };
    json!({
        "up_limit": limit("GlobalUPSpeedLimit", 0),
        "dl_limit": limit("GlobalDLSpeedLimit", 0),
        "alt_up_limit": limit("AlternativeGlobalUPSpeedLimit", 10),
        "alt_dl_limit": limit("AlternativeGlobalDLSpeedLimit", 10),
    })
}

/// Text that is no number means no limit. Upstream cuts off what does not fit too.
fn parse_limit(request: &Request) -> Result<i32> {
    request.require(&["limit"])?;
    Ok((parse::long(request.text("limit")).unwrap_or(0) as i32).max(0))
}

async fn set_speed_limits(context: &Context, request: &Request) -> Result {
    request.require(&["up_limit", "dl_limit", "alt_up_limit", "alt_dl_limit"])?;
    let limit = |name| Some(parse::int(request.text(name)).unwrap_or(0).max(0));
    let (download, upload) = (limit("dl_limit"), limit("up_limit"));
    let (alternative_download, alternative_upload) = (limit("alt_dl_limit"), limit("alt_up_limit"));
    let change = move |session: &mut Session| {
        session.set_speed_limits(false, download, upload);
        session.set_speed_limits(true, alternative_download, alternative_upload);
    };
    Ok(context.call(change).await?.into())
}

async fn use_alternative_limits(context: &Context, enabled: bool) -> Result {
    context.call(move |session| session.use_alternative_limits(enabled)).await?;
    Ok(String::new().into())
}

async fn ban_peers(context: &Context, request: &Request) -> Result {
    request.require(&["peers"])?;
    let peers: Vec<_> = request.text("peers").split('|').filter_map(PeerAddress::parse).collect();
    context.call(move |session| peers.iter().for_each(|peer| session.ban(peer.ip))).await?;
    Ok(String::new().into())
}
