//! The HTTP server of the WebUI and of the embedded tracker. Ported from upstream's `src/base/http`.

mod http;
pub mod mime;
mod server;

pub use http::{
    Content, Environment, Form, Headers, Method, Request, Response, TEXT, describe, from_latin1, send_file, to_latin1,
};
pub use hyper::StatusCode;
pub use server::{Handler, ListenOn, Server, describe_bind_error};
