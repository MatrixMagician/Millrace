//! One download with its redirects. Ported from upstream's `src/base/net/downloadhandlerimpl.cpp` and
//! `DownloadManager::processRequest`.

use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use flate2::write::{GzDecoder, ZlibDecoder};
use reqwest::header::{self, HeaderValue};
use reqwest::{RequestBuilder, Response, StatusCode, Url, redirect, retry};
use tokio::time::timeout;

use crate::error::{self, text};
use crate::proxy::{self, ProxyConfig};
use crate::size::friendly_unit;
use crate::{DownloadError, Downloaded, Downloader, Request, tls};

/// The common value of web browsers.
const MAX_REDIRECTIONS: usize = 20;
/// The redirects that Qt follows.
const REDIRECTS: [u16; 5] = [301, 302, 303, 307, 308];

/// The scheme of a URL that can be downloaded, in lower case.
pub(crate) fn scheme(url: &str) -> Option<&'static str> {
    let (scheme, rest) = url.split_once(':')?;
    let known = ["http", "https"].into_iter().find(|known| known.eq_ignore_ascii_case(scheme));
    known.filter(|_| !rest.is_empty())
}

/// `None` where upstream finds no host, which `Url` would read into `http:name`.
fn parse(url: &str) -> Option<Url> {
    scheme(url)?;
    url.split_once(':')?.1.starts_with("//").then_some(())?;
    Url::parse(url).ok().filter(Url::has_host)
}

/// What one request led to.
enum Step {
    Done(Vec<u8>),
    Redirect(String),
}

pub(crate) async fn download(downloader: &Downloader, request: &Request<'_>) -> Result<Downloaded, DownloadError> {
    let first = parse(request.url).ok_or_else(|| text(error::HOST_NOT_FOUND))?;
    let _turn = if request.skips_turns { None } else { downloader.turns.wait(&first).await };
    let mut url = first.clone();
    for _ in 0..=MAX_REDIRECTIONS {
        let credentials = request.credentials.filter(|_| url.origin() == first.origin());
        match step(downloader, &url, &Request { credentials, ..*request }).await? {
            Step::Done(data) => return Ok(Downloaded::Data(data)),
            Step::Redirect(location) => match follow(&url, location)? {
                Target::Magnet(magnet) => return Ok(Downloaded::Magnet(magnet)),
                Target::Url(next) => url = next,
            },
        }
    }
    Err(text(format!("Exceeded max redirections ({MAX_REDIRECTIONS})")))
}

enum Target {
    Url(Url),
    Magnet(String),
}

/// Where a redirect from `url` leads, if upstream follows it.
fn follow(url: &Url, location: String) -> Result<Target, DownloadError> {
    if location.get(..7).is_some_and(|start| start.eq_ignore_ascii_case("magnet:")) {
        return Ok(Target::Magnet(location));
    }
    let next = url.join(&location).map_err(|_| text(error::HOST_NOT_FOUND))?;
    let scheme = next.scheme();
    if scheme != "http" && scheme != "https" {
        return Err(text(format!("Redirect to unsupported or dangerous protocol: '{scheme}'.")));
    }
    if url.scheme() == "https" && scheme != "https" {
        return Err(text(format!("Redirect from a secure to an insecure protocol: '{scheme}'.")));
    }
    Ok(Target::Url(next))
}

/// Sends one request with the settings of this moment.
async fn step(downloader: &Downloader, url: &Url, options: &Request<'_>) -> Result<Step, DownloadError> {
    let _place = downloader.hosts.enter(url).await;
    let proxy = proxy::from_settings(&downloader.settings, if options.is_feed { "RSS" } else { "Misc" });
    let kind = proxy.as_ref().map(|proxy| proxy.kind);
    let client = client(downloader, proxy.as_ref(), options.user_agent)?;
    let mut request = client
        .get(url.clone())
        .header(header::REFERER, url.as_str())
        .header(header::CONNECTION, "Keep-Alive")
        .header(header::ACCEPT_ENCODING, "gzip, deflate")
        .header(header::ACCEPT_LANGUAGE, "en,*");
    let cookies = downloader.jar().header(url);
    if let Some(value) = cookies.and_then(|cookies| HeaderValue::from_bytes(&cookies).ok()) {
        request = request.header(header::COOKIE, value);
    }
    let send = async |request: RequestBuilder| {
        let response = timeout(downloader.timeout, request.send())
            .await
            .map_err(|_| text(error::CANCELED))?
            .map_err(|failure| error::transport(&failure, kind))?;
        keep_cookies(downloader, &response, url);
        Ok(response)
    };
    // A request without a body can always be repeated.
    let again = request.try_clone();
    let mut response = send(request).await?;
    if let (Some(login), Some(again)) = (login(&response, options.credentials), again) {
        response = send(again.header(header::AUTHORIZATION, login)).await?;
    }

    let status = response.status().as_u16();
    if status >= 400 {
        return Err(error::status(status));
    }
    if REDIRECTS.contains(&status) {
        let location = response.headers().get(header::LOCATION);
        // Without a `Location` Qt asks for the same URL again.
        let location = location.map_or(url.as_str().into(), |value| String::from_utf8_lossy(value.as_bytes()));
        return Ok(Step::Redirect(location.into_owned()));
    }
    body(downloader, response, options.limit).await.map(Step::Done)
}

/// As Qt, which sends name and password only after the server has asked for them, and in Latin-1.
fn login(response: &Response, credentials: Option<(&str, &str)>) -> Option<String> {
    let (user, password) = credentials.filter(|_| response.status() == StatusCode::UNAUTHORIZED)?;
    let challenges = response.headers().get_all(header::WWW_AUTHENTICATE);
    let is_basic =
        |value: &HeaderValue| value.as_bytes().get(..5).is_some_and(|name| name.eq_ignore_ascii_case(b"basic"));
    challenges.iter().any(is_basic).then_some(())?;
    let pair: Vec<u8> = format!("{user}:{password}").chars().map(|c| u8::try_from(c).unwrap_or(b'?')).collect();
    Some(format!("Basic {}", BASE64_STANDARD.encode(pair)))
}

fn client(
    downloader: &Downloader,
    proxy: Option<&ProxyConfig>,
    user_agent: Option<&str>,
) -> Result<reqwest::Client, DownloadError> {
    let ignore_errors = downloader.settings.get("Preferences/Advanced/IgnoreSSLErrors", false);
    let tls = tls::client_config(ignore_errors).ok_or_else(|| text(error::UNKNOWN_NETWORK))?;
    let mut builder = reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .user_agent(user_agent.map_or_else(browser_user_agent, str::to_owned))
        .redirect(redirect::Policy::none())
        .referer(false)
        .retry(retry::never())
        // The settings alone decide, not the environment.
        .no_proxy();
    let proxy_error = |_| text(error::PROXY_HOST_NOT_FOUND);
    if let Some(proxy) = proxy {
        builder = builder.proxy(proxy.build().map_err(proxy_error)?);
    }
    builder.build().map_err(|_| text(error::UNKNOWN_NETWORK))
}

/// Upstream poses as the Firefox of the month, to get past sites that block other clients.
fn browser_user_agent() -> String {
    // Firefox 125 came out on 2024-04-16.
    const BASE: (u64, u64) = (1_713_225_600, 125);
    const MONTH: u64 = 2_629_746;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let version = BASE.1 + now.saturating_sub(BASE.0) / MONTH;
    format!("Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:{version}.0) Gecko/20100101 Firefox/{version}.0")
}

fn keep_cookies(downloader: &Downloader, response: &Response, url: &Url) {
    let lines = response.headers().get_all(header::SET_COOKIE);
    if lines.iter().next().is_none() {
        return;
    }
    let mut jar = downloader.jar();
    jar.receive(lines.iter().map(HeaderValue::as_bytes), url);
    jar.store(&downloader.settings);
}

/// The body, decompressed, and no larger than `limit` unless that is 0.
async fn body(downloader: &Downloader, mut response: Response, limit: u64) -> Result<Vec<u8>, DownloadError> {
    let encoding = response.headers().get(header::CONTENT_ENCODING);
    let mut decoder = Decoder::new(encoding.map_or(&[][..], HeaderValue::as_bytes))?;
    // The announced length counts the bytes before decompression.
    let announced = response.content_length().filter(|_| matches!(decoder, Decoder::Plain(_)));
    let too_large = |size: u64| limit > 0 && size > limit;
    let exceeded = || {
        let (size, limit) = (friendly_unit(announced), friendly_unit(Some(limit)));
        text(format!("The file size ({size}) exceeds the download limit ({limit})"))
    };
    if announced.is_some_and(too_large) {
        return Err(exceeded());
    }
    loop {
        let chunk = timeout(downloader.timeout, response.chunk())
            .await
            .map_err(|_| text(error::CANCELED))?
            .map_err(|_| text(error::CLOSED))?;
        let done = chunk.is_none();
        match chunk {
            Some(chunk) => decoder.write(&chunk)?,
            None => decoder.finish()?,
        }
        if too_large(decoder.len()) {
            return Err(exceeded());
        }
        if done {
            return Ok(decoder.into_data());
        }
    }
}

/// Undoes the `Content-Encoding` as the body arrives, so that the size limit sees the real size.
enum Decoder {
    Plain(Vec<u8>),
    Gzip(Box<GzDecoder<Vec<u8>>>),
    Deflate(ZlibDecoder<Vec<u8>>),
}

impl Decoder {
    fn new(encoding: &[u8]) -> Result<Self, DownloadError> {
        Ok(match encoding.to_ascii_lowercase().as_slice() {
            b"" | b"identity" => Self::Plain(Vec::new()),
            b"gzip" => Self::Gzip(Box::new(GzDecoder::new(Vec::new()))),
            b"deflate" => Self::Deflate(ZlibDecoder::new(Vec::new())),
            _ => return Err(text(error::BAD_CONTENT)),
        })
    }

    fn write(&mut self, chunk: &[u8]) -> Result<(), DownloadError> {
        match self {
            Self::Plain(data) => {
                data.extend_from_slice(chunk);
                Ok(())
            }
            Self::Gzip(decoder) => decoder.write_all(chunk),
            Self::Deflate(decoder) => decoder.write_all(chunk),
        }
        .map_err(|_| text(error::BAD_CONTENT))
    }

    fn finish(&mut self) -> Result<(), DownloadError> {
        match self {
            Self::Plain(_) => Ok(()),
            Self::Gzip(decoder) => decoder.try_finish(),
            Self::Deflate(decoder) => decoder.try_finish(),
        }
        .map_err(|_| text(error::BAD_CONTENT))
    }

    fn data(&self) -> &Vec<u8> {
        match self {
            Self::Plain(data) => data,
            Self::Gzip(decoder) => decoder.get_ref(),
            Self::Deflate(decoder) => decoder.get_ref(),
        }
    }

    fn len(&self) -> u64 {
        u64::try_from(self.data().len()).unwrap_or(u64::MAX)
    }

    fn into_data(mut self) -> Vec<u8> {
        std::mem::take(match &mut self {
            Self::Plain(data) => data,
            Self::Gzip(decoder) => decoder.get_mut(),
            Self::Deflate(decoder) => decoder.get_mut(),
        })
    }
}
