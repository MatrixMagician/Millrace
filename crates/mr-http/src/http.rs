//! Requests and answers. Ported from upstream's `requestparser.cpp`, `rangerequest.cpp`,
//! `responseserialization.cpp` and `asyncfilesender.cpp`.

use std::collections::BTreeMap;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::net::SocketAddr;

use flate2::Compression;
use flate2::write::GzEncoder;
use hyper::StatusCode;
use hyper::body::Bytes;
use memchr::memmem::Finder;
use mr_config::Utf8Path;
use percent_encoding::percent_decode;

use crate::mime;

/// Names are in lower case. Values are Latin-1, as in upstream.
pub type Headers = BTreeMap<String, String>;

pub const TEXT: &str = "text/plain; charset=UTF-8";
pub const MAX_BODY: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Get,
    Head,
    Post,
}

#[derive(Debug)]
pub struct Request {
    pub method: Method,
    pub path: String,
    pub headers: Headers,
    /// The values are bytes, because trackers get hashes in them.
    pub query: BTreeMap<String, Vec<u8>>,
    pub form: Form,
}

/// What a `POST` request brings.
#[derive(Clone, Debug, Default)]
pub struct Form {
    pub params: BTreeMap<String, String>,
    /// Uploaded files by name.
    pub files: BTreeMap<String, Vec<u8>>,
}

impl Request {
    /// An absent header reads as an empty one.
    pub fn header(&self, name: &str) -> &str {
        self.headers.get(name).map_or("", String::as_str)
    }
}

/// Both ends of the connection.
#[derive(Clone, Copy, Debug)]
pub struct Environment {
    pub local: SocketAddr,
    pub client: SocketAddr,
}

pub fn from_latin1(bytes: &[u8]) -> String {
    bytes.iter().copied().map(char::from).collect()
}

pub fn to_latin1(text: &str) -> Vec<u8> {
    text.chars().map(|c| u8::try_from(c).unwrap_or(b'?')).collect()
}

fn unquote(text: &str) -> &str {
    text.strip_prefix('"').and_then(|rest| rest.strip_suffix('"')).unwrap_or(text)
}

/// Splits the target of a request into its path and its parameters. Parameters without a name are dropped.
pub fn parse_target(target: &str) -> (String, BTreeMap<String, Vec<u8>>) {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let decode = |text: &str| percent_decode(text.as_bytes()).decode_utf8_lossy().into_owned();
    let pairs = query.split('&').filter_map(|parameter| parameter.split_once('='));
    let pairs = pairs.filter(|(name, _)| !name.is_empty());
    let bytes = |text: &str| percent_decode(text.replace('+', " ").as_bytes()).collect();
    let parameters = pairs.map(|(name, value)| (decode(&name.replace('+', " ")), bytes(value)));
    (decode(path), parameters.collect())
}

/// `None` if the body is not a form.
pub fn parse_form(content_type: &str, body: &[u8]) -> Option<Form> {
    let kind = content_type.to_ascii_lowercase();
    if kind.starts_with("application/x-www-form-urlencoded") {
        return Some(parse_url_encoded(&String::from_utf8_lossy(body)));
    }
    if kind.starts_with("multipart/form-data") {
        let boundary = unquote(content_type.split_once("boundary=")?.1);
        return (!boundary.is_empty()).then(|| parse_multipart(&to_latin1(boundary), body))?;
    }
    None
}

fn parse_url_encoded(body: &str) -> Form {
    let body = body.replace('+', " ");
    let pairs = body.split('&').map(|pair| pair.split_once('=').unwrap_or((pair, "")));
    let params = pairs.map(|(name, value)| (decode_form_text(name), decode_form_text(value))).collect();
    Form { params, ..Default::default() }
}

/// `QUrlQuery` leaves a text alone if any `%` in it is not the start of an escape.
fn decode_form_text(text: &str) -> String {
    let is_escape = |rest: &str| rest.bytes().take(2).filter(u8::is_ascii_hexdigit).count() == 2;
    if !text.split('%').skip(1).all(is_escape) {
        return text.to_owned();
    }
    percent_decode(text.as_bytes()).decode_utf8_lossy().into_owned()
}

fn parse_multipart(boundary: &[u8], body: &[u8]) -> Option<Form> {
    let start = [b"--", boundary, b"\r\n"].concat();
    let start = Finder::new(&start);
    let end = [b"--", boundary, b"--\r\n"].concat();
    let mut form = Form::default();
    let mut rest = body.strip_suffix(&end[..]).unwrap_or(body);
    while !rest.is_empty() {
        let (part, next) = split_at(rest, &start).unwrap_or((rest, b""));
        if !part.is_empty() {
            parse_part(part, &mut form)?;
        }
        rest = next;
    }
    let is_empty = form.params.is_empty() && form.files.is_empty();
    (!is_empty).then_some(form)
}

/// A part with a file name goes to the files, any other to the parameters.
fn parse_part(part: &[u8], form: &mut Form) -> Option<()> {
    let (head, data) = split_at(part, &Finder::new(b"\r\n\r\n"))?;
    let data = data.strip_suffix(b"\r\n").unwrap_or(data);
    let mut fields = BTreeMap::new();
    for line in from_latin1(head).split("\r\n").filter(|line| !line.is_empty()) {
        let (name, _) = line.split_once(':').filter(|(name, _)| !name.is_empty())?;
        if name.trim().eq_ignore_ascii_case("content-disposition") {
            let directives = line.split(';').filter_map(|directive| directive.split_once('='));
            let directive =
                |(name, value): (&str, &str)| (name.trim().to_lowercase(), unquote(value.trim()).to_owned());
            fields.extend(directives.map(directive));
        }
    }
    if let Some(name) = fields.remove("filename") {
        form.files.insert(name, data.to_vec());
    } else {
        form.params.insert(fields.remove("name")?, String::from_utf8_lossy(data).into_owned());
    }
    Some(())
}

/// The finder takes linear time for any separator. A client chooses the boundary.
fn split_at<'a>(bytes: &'a [u8], separator: &Finder) -> Option<(&'a [u8], &'a [u8])> {
    let at = separator.find(bytes)?;
    Some((&bytes[..at], &bytes[at + separator.needle().len()..]))
}

#[derive(Debug)]
pub enum Content {
    Bytes(Bytes),
    /// The next `length` bytes of a file.
    File {
        file: std::fs::File,
        length: u64,
    },
}

#[derive(Debug)]
pub struct Response {
    pub status: StatusCode,
    pub headers: Headers,
    pub content: Content,
}

impl Response {
    pub fn new(status: StatusCode, headers: Headers, content: impl Into<Bytes>) -> Self {
        Self { status, headers, content: Content::Bytes(content.into()) }
    }

    /// Without the headers that every other answer has, as upstream sends its lowest level of errors.
    pub fn bare(status: StatusCode) -> Self {
        Self::new(status, Headers::new(), "")
    }

    /// Compresses what is worth it, if the client can read it.
    pub fn compress(&mut self, accepted_encodings: &str) {
        const SMALL: usize = 1024;
        const HARD_TO_COMPRESS: &[&str] = &["image/gif", "image/jpeg", "image/png", "image/webp"];
        let Content::Bytes(content) = &self.content else {
            return;
        };
        let kind = self.headers.get("content-type").map_or("", String::as_str);
        if content.len() <= SMALL || HARD_TO_COMPRESS.contains(&kind) || !accepts_gzip(accepted_encodings) {
            return;
        }
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        let compressed = encoder.write_all(content).and_then(|()| encoder.finish());
        if let Ok(compressed) = compressed
            && compressed.len() + "Content-Encoding: gzip\r\n".len() < content.len()
        {
            self.content = Content::Bytes(compressed.into());
            self.headers.insert("content-encoding".to_owned(), "gzip".to_owned());
        }
    }
}

fn accepts_gzip(encodings: &str) -> bool {
    encodings.split(',').map(str::trim).any(|entry| {
        let Some(rest) = ["gzip", "*"].iter().find_map(|name| entry.strip_prefix(name)) else {
            return false;
        };
        let quality = rest.get(1..).and_then(|rest| rest.trim().strip_prefix("q="));
        rest.is_empty() || quality.and_then(|quality| quality.parse::<f64>().ok()).is_some_and(|quality| quality > 0.0)
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Range {
    /// The first and the last byte. Without a last one the range goes to the end.
    From(u64, Option<u64>),
    Last(u64),
}

impl Range {
    /// `None` for several ranges and for everything malformed.
    fn parse(header: &str) -> Option<Self> {
        let number = |text: &str| {
            let is_number = text.bytes().all(|byte| byte.is_ascii_digit());
            is_number.then(|| text.parse::<i64>().ok()?.try_into().ok()).flatten()
        };
        let (start, end) = header.strip_prefix("bytes=")?.split_once('-')?;
        if start.is_empty() {
            return number(end).filter(|&length| length > 0).map(Self::Last);
        }
        let start = number(start)?;
        if end.is_empty() {
            return Some(Self::From(start, None));
        }
        number(end).filter(|&end| end >= start).map(|end| Self::From(start, Some(end)))
    }

    /// First byte and length in a file of this size.
    fn resolve(self, size: u64) -> Option<(u64, u64)> {
        let (start, length) = match self {
            Self::From(start, None) => (start, size.checked_sub(start)?),
            Self::From(start, Some(end)) => (start, end - start + 1),
            Self::Last(length) => (size.checked_sub(length)?, length),
        };
        (length > 0 && start.checked_add(length)? <= size).then_some((start, length))
    }
}

/// Answers with a file from the disk. `range` is the header of the request. It blocks.
pub fn send_file(path: &Utf8Path, range: &str, headers: &Headers) -> Response {
    let range = match range {
        "" => None,
        range => match Range::parse(range) {
            None => return Response::bare(StatusCode::BAD_REQUEST),
            range => range,
        },
    };
    open_range(path, range, headers)
        .unwrap_or_else(|error| Response::new(StatusCode::INTERNAL_SERVER_ERROR, Headers::new(), describe(&error)))
}

fn open_range(path: &Utf8Path, range: Option<Range>, headers: &Headers) -> io::Result<Response> {
    let mut file = std::fs::File::open(path)?;
    let size = file.metadata()?.len();
    let mut start = Vec::new();
    (&file).take(mime::LONGEST_SIGNATURE).read_to_end(&mut start)?;

    let mut headers = headers.clone();
    let mut insert = |name: &str, value: String| headers.insert(name.to_owned(), value);
    let (status, (offset, length)) = match range.map(|range| range.resolve(size)) {
        None => (StatusCode::OK, (0, size)),
        Some(None) => {
            let mut response = Response::bare(StatusCode::RANGE_NOT_SATISFIABLE);
            response.headers.insert("content-range".to_owned(), format!("bytes */{size}"));
            return Ok(response);
        }
        Some(Some((offset, length))) => {
            insert("content-range", format!("bytes {offset}-{}/{size}", offset + length - 1));
            (StatusCode::PARTIAL_CONTENT, (offset, length))
        }
    };
    file.seek(SeekFrom::Start(offset))?;
    let name = path.file_name().unwrap_or_default();
    insert("accept-ranges", "bytes".to_owned());
    insert("content-type", mime::of_file(name, &start).to_owned());
    insert("content-disposition", format!("attachment; filename=\"{name}\""));
    Ok(Response { status, headers, content: Content::File { file, length } })
}

/// The text of the system without Rust's error number, as Qt gives it.
pub fn describe(error: &io::Error) -> String {
    let text = error.to_string();
    text.split(" (os error").next().unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use hyper::StatusCode;

    use super::{Headers, Response, parse_form};

    #[test]
    fn pictures_are_not_compressed_again() {
        for (kind, is_compressed) in [
            ("image/gif", false),
            ("image/jpeg", false),
            ("image/png", false),
            ("image/webp", false),
            ("image/svg+xml", true),
        ] {
            let headers = Headers::from([("content-type".to_owned(), kind.to_owned())]);
            let mut response = Response::new(StatusCode::OK, headers, vec![b'a'; 5000]);
            response.compress("gzip");
            assert_eq!(response.headers.contains_key("content-encoding"), is_compressed, "{kind}");
        }
    }

    #[test]
    fn a_long_boundary_cannot_hold_up_the_server() {
        let boundary = "-".repeat(64 * 1024);
        let start = Instant::now();
        let form = parse_form(&format!("multipart/form-data; boundary={boundary}"), &vec![b'-'; 4 * 1024 * 1024]);
        assert!(form.is_none());
        assert!(start.elapsed() < Duration::from_secs(1), "{:?}", start.elapsed());
    }
}
