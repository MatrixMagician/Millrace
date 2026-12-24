//! HTTP/1.1 on hyper. Ported from upstream's `src/base/http/{server,connection}.cpp`.

use std::convert::Infallible;
use std::io::{self, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, ready};
use std::time::Duration;

use arc_swap::ArcSwapOption;
use hyper::body::{Body, Bytes, Frame, Incoming, SizeHint};
use hyper::header::{ACCEPT_ENCODING, CONNECTION, CONTENT_LENGTH, HeaderMap, HeaderName, HeaderValue};
use hyper::http::request::Parts;
use hyper::service::service_fn;
use hyper::{StatusCode, Version};
use hyper_util::rt::TokioIo;
use socket2::{Domain, Protocol, Socket, Type};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, watch};
use tokio::task::{JoinHandle, spawn_blocking};
use tokio::time::{Instant, sleep, sleep_until, timeout};
use tokio_rustls::TlsAcceptor;

use crate::http::{
    Content, Environment, MAX_BODY, Method, Request, Response, describe, from_latin1, parse_form, parse_target,
    to_latin1,
};

/// Upstream has no limit of its own.
const MAX_HEADERS: usize = 1000;
const MAX_CONNECTIONS: u32 = 500;
const MAX_IDLE: Duration = Duration::from_secs(7);
/// How long open requests may still take when the server ends.
const GRACE: Duration = Duration::from_secs(1);
const CHUNK: u64 = 256 * 1024;

/// Answers requests. A handler that has started runs to its end, even if the client goes away.
pub trait Handler: Send + Sync + 'static {
    fn handle(self: Arc<Self>, request: Request, environment: Environment) -> impl Future<Output = Response> + Send;
}

/// Where to listen. `None` for every IPv4 and IPv6 address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListenOn {
    pub address: Option<IpAddr>,
    pub port: u16,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Running,
    /// Requests that have started get their answer.
    Ending,
    Ended,
}

/// Connections stay open when the server moves to another address.
pub struct Server {
    listener: Option<Listener>,
    tls: Arc<ArcSwapOption<TlsAcceptor>>,
    free_connections: Arc<Semaphore>,
    phase: watch::Sender<Phase>,
}

struct Listener {
    on: ListenOn,
    local: SocketAddr,
    task: JoinHandle<()>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Default for Server {
    fn default() -> Self {
        Self::new()
    }
}

impl Server {
    pub fn new() -> Self {
        Self {
            listener: None,
            tls: Arc::default(),
            free_connections: Arc::new(Semaphore::new(MAX_CONNECTIONS as usize)),
            phase: watch::Sender::new(Phase::Running),
        }
    }

    /// For new connections. Without a certificate the server speaks plain HTTP.
    pub fn set_tls(&self, tls: Option<TlsAcceptor>) {
        self.tls.store(tls.map(Arc::new));
    }

    /// Stops to accept connections unless the server already listens there.
    pub async fn leave_unless(&mut self, on: Option<ListenOn>) {
        if let Some(mut listener) = self.listener.take_if(|listener| Some(listener.on) != on) {
            listener.task.abort();
            // The socket is closed once the task has ended.
            let _ = (&mut listener.task).await;
        }
    }

    /// Returns the real address, and whether it is new.
    pub fn listen<H: Handler>(&mut self, on: ListenOn, handler: &Arc<H>) -> io::Result<(SocketAddr, bool)> {
        if let Some(listener) = &self.listener {
            return Ok((listener.local, false));
        }
        let socket = bind(on)?;
        let local = socket.local_addr()?;
        let connections = Connections {
            handler: Arc::clone(handler),
            tls: Arc::clone(&self.tls),
            free: Arc::clone(&self.free_connections),
            phase: self.phase.subscribe(),
        };
        self.listener = Some(Listener { on, local, task: tokio::spawn(connections.accept(socket)) });
        Ok((local, true))
    }

    /// Returns when every connection has ended.
    pub async fn stop(mut self) {
        self.listener = None;
        self.phase.send_replace(Phase::Ending);
        if timeout(GRACE, self.free_connections.acquire_many(MAX_CONNECTIONS)).await.is_err() {
            self.phase.send_replace(Phase::Ended);
        }
    }
}

fn bind(on: ListenOn) -> io::Result<TcpListener> {
    let Some(address) = on.address else {
        let every = SocketAddr::from((Ipv6Addr::UNSPECIFIED, on.port));
        let every_ipv4 = SocketAddr::from((Ipv4Addr::UNSPECIFIED, on.port));
        // A system without IPv6 has only the other one.
        return match bind_to(every, false) {
            Err(error) if error.kind() != ErrorKind::AddrInUse => bind_to(every_ipv4, true),
            result => result,
        };
    };
    bind_to(SocketAddr::from((address, on.port)), true)
}

fn bind_to(address: SocketAddr, only_v6: bool) -> io::Result<TcpListener> {
    const BACKLOG: i32 = 50;
    let socket = Socket::new(Domain::for_address(address), Type::STREAM, Some(Protocol::TCP))?;
    if address.is_ipv6() {
        socket.set_only_v6(only_v6)?;
    }
    socket.set_reuse_address(true)?;
    socket.set_nonblocking(true)?;
    socket.bind(&address.into())?;
    socket.listen(BACKLOG)?;
    TcpListener::from_std(socket.into())
}

/// Why `Server::listen` failed, in Qt's words.
pub fn describe_bind_error(error: &io::Error) -> String {
    match error.kind() {
        ErrorKind::AddrInUse => "The bound address is already in use".to_owned(),
        ErrorKind::AddrNotAvailable => "The address is not available".to_owned(),
        ErrorKind::PermissionDenied => "The address is protected".to_owned(),
        ErrorKind::InvalidInput => "Unsupported socket operation".to_owned(),
        _ => describe(error),
    }
}

struct Connections<H> {
    handler: Arc<H>,
    tls: Arc<ArcSwapOption<TlsAcceptor>>,
    free: Arc<Semaphore>,
    phase: watch::Receiver<Phase>,
}

impl<H: Handler> Connections<H> {
    async fn accept(self, socket: TcpListener) {
        loop {
            let Ok((stream, client)) = socket.accept().await else {
                // Most likely the process has no free file descriptor.
                sleep(Duration::from_millis(100)).await;
                continue;
            };
            // Too many connections: this one is closed at once.
            let Ok(permit) = Arc::clone(&self.free).try_acquire_owned() else {
                continue;
            };
            let Ok(local) = stream.local_addr() else {
                continue;
            };
            let connection = Connection {
                handler: Arc::clone(&self.handler),
                environment: Environment { local, client },
                activity: Arc::default(),
            };
            let (tls, phase) = (self.tls.load_full(), self.phase.clone());
            tokio::spawn(async move {
                connection.run(stream, tls, phase).await;
                drop(permit);
            });
        }
    }
}

struct Connection<H> {
    handler: Arc<H>,
    environment: Environment,
    activity: Arc<Activity>,
}

impl<H: Handler> Connection<H> {
    async fn run(self, stream: TcpStream, tls: Option<Arc<TlsAcceptor>>, mut phase: watch::Receiver<Phase>) {
        let activity = Arc::clone(&self.activity);
        let stream = Watched { stream, activity: Arc::clone(&activity) };
        let mut ended = phase.clone();
        let serve = async {
            match tls {
                None => self.serve(stream, &mut phase).await,
                Some(tls) => {
                    if let Ok(stream) = tls.accept(stream).await {
                        self.serve(stream, &mut phase).await;
                    }
                }
            }
        };
        tokio::select! {
            () = serve => {}
            () = activity.expired() => {}
            _ = ended.wait_for(|phase| *phase == Phase::Ended) => {}
        }
    }

    async fn serve(&self, stream: impl AsyncRead + AsyncWrite + Unpin, phase: &mut watch::Receiver<Phase>) {
        let service = service_fn(|request| async { Ok::<_, Infallible>(self.answer(request).await) });
        let mut builder = hyper::server::conn::http1::Builder::new();
        builder.half_close(true).max_headers(MAX_HEADERS);
        let connection = builder.serve_connection(TokioIo::new(stream), service);
        let mut connection = pin!(connection);
        // Errors concern the client only: it broke the protocol or went away.
        tokio::select! {
            _ = connection.as_mut() => return,
            _ = phase.wait_for(|phase| *phase != Phase::Running) => {}
        }
        connection.as_mut().graceful_shutdown();
        let _ = connection.await;
    }

    async fn answer(&self, request: hyper::Request<Incoming>) -> hyper::Response<Outgoing> {
        let (parts, body) = request.into_parts();
        let connection = connection_option(&parts);
        let is_head = parts.method == hyper::Method::HEAD;
        let encodings =
            parts.headers.get_all(ACCEPT_ENCODING).iter().next_back().map(|value| from_latin1(value.as_bytes()));
        let request = match read(parts, body).await {
            Ok(request) => request,
            // What follows on the connection may be anything.
            Err(status) => return outgoing(Response::bare(status), is_head, Some("close")),
        };
        self.activity.is_answering.store(true, Ordering::Relaxed);
        let response = Arc::clone(&self.handler).handle(request, self.environment).await;
        let response = compress(response, encodings).await;
        self.activity.is_answering.store(false, Ordering::Relaxed);
        self.activity.touch();
        outgoing(response, is_head, connection)
    }
}

/// What the `Connection` header says. HTTP/1.0 needs none for a connection that ends. Upstream ignores
/// the wish of the client and keeps every connection.
fn connection_option(parts: &Parts) -> Option<&'static str> {
    let has = |wanted: &str| {
        let values = parts.headers.get_all(CONNECTION).iter().filter_map(|value| value.to_str().ok());
        values.flat_map(|value| value.split(',')).any(|option| option.trim().eq_ignore_ascii_case(wanted))
    };
    match parts.version {
        Version::HTTP_10 => has("keep-alive").then_some("keep-alive"),
        _ if has("close") => Some("close"),
        _ => Some("keep-alive"),
    }
}

async fn read(parts: Parts, body: Incoming) -> Result<Request, StatusCode> {
    let method = match parts.method {
        hyper::Method::GET => Method::Get,
        hyper::Method::HEAD => Method::Head,
        hyper::Method::POST => Method::Post,
        other if other.as_str().bytes().all(|byte| byte.is_ascii_uppercase()) => {
            return Err(StatusCode::NOT_IMPLEMENTED);
        }
        _ => return Err(StatusCode::BAD_REQUEST),
    };
    let (path, query) = parse_target(&parts.uri.to_string());
    // The last of several headers with one name counts.
    let header = |(name, value): (&HeaderName, &HeaderValue)| (name.as_str().to_owned(), from_latin1(value.as_bytes()));
    let headers = parts.headers.iter().map(header).collect();
    let mut request = Request { method, path, headers, query, form: Default::default() };
    if method == Method::Post {
        let body = read_body(body).await?;
        if !body.is_empty() {
            let kind = request.header("content-type").to_owned();
            // A body may be large.
            let form = spawn_blocking(move || parse_form(&kind, &body)).await;
            request.form = form.ok().flatten().ok_or(StatusCode::BAD_REQUEST)?;
        }
    }
    Ok(request)
}

async fn read_body(body: Incoming) -> Result<Vec<u8>, StatusCode> {
    if body.size_hint().lower() > MAX_BODY as u64 {
        return Err(StatusCode::BAD_REQUEST);
    }
    let mut body = pin!(body);
    let mut bytes = Vec::new();
    while let Some(frame) = std::future::poll_fn(|context| body.as_mut().poll_frame(context)).await {
        let Ok(data) = frame.map_err(|_| StatusCode::BAD_REQUEST)?.into_data() else {
            continue;
        };
        if bytes.len() + data.len() > MAX_BODY {
            return Err(StatusCode::PAYLOAD_TOO_LARGE);
        }
        bytes.extend_from_slice(&data);
    }
    Ok(bytes)
}

async fn compress(mut response: Response, encodings: Option<String>) -> Response {
    let (Some(encodings), Content::Bytes(_)) = (encodings, &response.content) else {
        return response;
    };
    let compress = move || {
        response.compress(&encodings);
        response
    };
    spawn_blocking(compress).await.unwrap_or_else(|_| Response::bare(StatusCode::INTERNAL_SERVER_ERROR))
}

fn outgoing(response: Response, is_head: bool, connection: Option<&'static str>) -> hyper::Response<Outgoing> {
    let length = match &response.content {
        Content::Bytes(bytes) => bytes.len() as u64,
        Content::File { length, .. } => *length,
    };
    let body = match response.content {
        _ if is_head => Outgoing::Bytes(Bytes::new()),
        Content::Bytes(bytes) => Outgoing::Bytes(bytes),
        Content::File { file, length } => Outgoing::File(FileBody::new(file, length)),
    };
    let mut headers = HeaderMap::new();
    for (name, value) in &response.headers {
        // The user may have set headers that cannot be sent.
        let name = HeaderName::from_bytes(name.as_bytes());
        if let (Ok(name), Ok(value)) = (name, HeaderValue::from_bytes(&to_latin1(value)))
            && name != CONTENT_LENGTH
            && name != hyper::header::TRANSFER_ENCODING
        {
            headers.append(name, value);
        }
    }
    headers.insert(CONTENT_LENGTH, length.into());
    if let Some(option) = connection.filter(|option| *option == "close" || !headers.contains_key(CONNECTION)) {
        headers.insert(CONNECTION, HeaderValue::from_static(option));
    }
    let mut outgoing = hyper::Response::new(body);
    *outgoing.status_mut() = response.status;
    *outgoing.headers_mut() = headers;
    outgoing
}

enum Outgoing {
    Bytes(Bytes),
    File(FileBody),
}

struct FileBody {
    file: tokio::fs::File,
    left: u64,
    buffer: Vec<u8>,
}

impl FileBody {
    fn new(file: std::fs::File, left: u64) -> Self {
        Self { file: file.into(), left, buffer: Vec::new() }
    }

    fn poll_chunk(&mut self, context: &mut Context<'_>) -> Poll<Option<io::Result<Bytes>>> {
        if self.left == 0 {
            return Poll::Ready(None);
        }
        self.buffer.resize(self.left.min(CHUNK) as usize, 0);
        let mut buffer = ReadBuf::new(&mut self.buffer);
        ready!(Pin::new(&mut self.file).poll_read(context, &mut buffer))?;
        let length = buffer.filled().len();
        if length == 0 {
            // The client learns from the broken connection that something is missing.
            return Poll::Ready(Some(Err(ErrorKind::UnexpectedEof.into())));
        }
        self.left -= length as u64;
        self.buffer.truncate(length);
        Poll::Ready(Some(Ok(std::mem::take(&mut self.buffer).into())))
    }
}

impl Body for Outgoing {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        match &mut *self {
            Self::Bytes(bytes) if bytes.is_empty() => Poll::Ready(None),
            Self::Bytes(bytes) => Poll::Ready(Some(Ok(Frame::data(std::mem::take(bytes))))),
            Self::File(file) => file.poll_chunk(context).map_ok(Frame::data),
        }
    }

    fn is_end_stream(&self) -> bool {
        match self {
            Self::Bytes(bytes) => bytes.is_empty(),
            Self::File(file) => file.left == 0,
        }
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(match self {
            Self::Bytes(bytes) => bytes.len() as u64,
            Self::File(file) => file.left,
        })
    }
}

/// What ends an idle connection.
struct Activity {
    last: Mutex<Instant>,
    is_answering: AtomicBool,
    /// The client is slow to read. Such a connection may take its time.
    is_writing: AtomicBool,
}

impl Default for Activity {
    fn default() -> Self {
        Self {
            last: Mutex::new(Instant::now()),
            is_answering: AtomicBool::default(),
            is_writing: AtomicBool::default(),
        }
    }
}

impl Activity {
    fn touch(&self) {
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
    }

    async fn expired(&self) {
        loop {
            let end = *self.last.lock().unwrap_or_else(PoisonError::into_inner) + MAX_IDLE;
            let is_busy = self.is_answering.load(Ordering::Relaxed) || self.is_writing.load(Ordering::Relaxed);
            if is_busy {
                sleep(MAX_IDLE).await;
            } else if Instant::now() >= end {
                return;
            } else {
                sleep_until(end).await;
            }
        }
    }
}

/// Notes when bytes move.
struct Watched {
    stream: TcpStream,
    activity: Arc<Activity>,
}

impl AsyncRead for Watched {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buffer.filled().len();
        let result = ready!(Pin::new(&mut self.stream).poll_read(context, buffer));
        if buffer.filled().len() > before {
            self.activity.touch();
        }
        Poll::Ready(result)
    }
}

impl Watched {
    fn note(&self, result: Poll<io::Result<usize>>) -> Poll<io::Result<usize>> {
        self.activity.is_writing.store(result.is_pending(), Ordering::Relaxed);
        if matches!(result, Poll::Ready(Ok(_))) {
            self.activity.touch();
        }
        result
    }
}

impl AsyncWrite for Watched {
    fn poll_write(mut self: Pin<&mut Self>, context: &mut Context<'_>, bytes: &[u8]) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.stream).poll_write(context, bytes);
        self.note(result)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        slices: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.stream).poll_write_vectored(context, slices);
        self.note(result)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(context)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(context)
    }
}
