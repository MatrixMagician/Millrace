use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Map, Value, json};

use crate::http::{BOUNDARY, Response, exchange, multipart, url_encoded};
use crate::names::Names;
use crate::normal::Reader;
use crate::{Action, Place, Scenario, Site, Step};

/// How long `until` may take.
const PATIENCE: Duration = Duration::from_secs(30);
const PAUSE: Duration = Duration::from_millis(50);

/// The normalised answers to the requests of a scenario.
#[derive(Debug, Default)]
pub struct Transcript {
    pub steps: Vec<Value>,
    /// Why the replay ended early.
    pub error: Option<String>,
}

impl Transcript {
    pub fn to_json(&self) -> Value {
        let mut value = json!({"steps": self.steps});
        if let Some(error) = &self.error {
            value["error"] = json!(error);
        }
        value
    }
}

/// Runs a scenario against the program at `site`, which may still be starting.
pub fn replay(scenario: &Scenario, site: &Site, place: &mut dyn Place) -> Transcript {
    let mut transcript = Transcript::default();
    let end = Replay::start(scenario, site, place).and_then(|mut replay| {
        for (index, step) in scenario.steps.iter().enumerate() {
            replay.run(step, &mut transcript.steps).with_context(|| format!("step {index}, {}", step.action))?;
        }
        Ok(())
    });
    transcript.error = end.err().map(|error| format!("{error:#}"));
    transcript
}

struct Replay<'a> {
    names: Names,
    address: SocketAddr,
    place: &'a mut dyn Place,
    cookies: HashMap<String, BTreeMap<String, String>>,
}

impl<'a> Replay<'a> {
    fn start(scenario: &Scenario, site: &Site, place: &'a mut dyn Place) -> Result<Self> {
        let address = SocketAddr::from(([127, 0, 0, 1], site.ports.web));
        let mut replay = Self { names: site.names()?, address, place, cookies: HashMap::new() };
        replay.wait_for_program()?;
        if let Some(seeder) = &scenario.seeder {
            replay.place.start_seeder(seeder)?;
        }
        if scenario.login {
            let form = [("username", crate::USER), ("password", crate::PASSWORD)];
            let form = form.map(|(name, value)| (name.to_owned(), value.to_owned()));
            let head =
                [("Host", address.to_string()), ("Content-Type", "application/x-www-form-urlencoded".to_owned())];
            let head = head.map(|(name, value)| (name.to_owned(), value));
            let request = serialise("POST", "/api/v2/auth/login", &head, url_encoded(&form).as_bytes());
            let answers = exchange(address, &request, 1)?;
            ensure!(answers[0].status < 300, "the login was refused with {}", answers[0].status);
            replay.keep_cookies("main", &answers[0]);
            replay.wait_for_session()?;
        }
        Ok(replay)
    }

    fn wait_for_program(&self) -> Result<()> {
        let deadline = Instant::now() + PATIENCE;
        while std::net::TcpStream::connect(self.address).is_err() {
            ensure!(Instant::now() < deadline, "nothing listens on {}", self.address);
            sleep(PAUSE);
        }
        Ok(())
    }

    /// The first answers would otherwise depend on how fast libtorrent opens its ports.
    fn wait_for_session(&self) -> Result<()> {
        let step = Step { client: "main".to_owned(), ..Step::default() };
        let request = self.request(&step, "GET", "transfer/info")?;
        let deadline = Instant::now() + PATIENCE;
        while Instant::now() < deadline {
            let response = exchange(self.address, &request, 1)?.remove(0);
            let body: Value = serde_json::from_slice(&response.body).unwrap_or_default();
            if body["connection_status"] != "disconnected" {
                return Ok(());
            }
            sleep(PAUSE);
        }
        bail!("the program does not listen for peers")
    }

    fn run(&mut self, step: &Step, transcript: &mut Vec<Value>) -> Result<()> {
        match &step.action {
            Action::Sleep(time) => sleep(*time),
            Action::Restart => {
                self.place.restart()?;
                self.wait_for_program()?;
            }
            Action::Raw(answers) => {
                let request = self.names.expand(step.body.as_deref().context("a raw step has a body")?)?;
                for response in exchange(self.address, request.as_bytes(), *answers)? {
                    transcript.push(self.record(step, &response, request.starts_with("HEAD ")));
                }
            }
            Action::Request { method, path } => {
                let address = self.address_for(step)?;
                let request = self.request(step, method, path)?;
                let deadline = Instant::now() + PATIENCE;
                let (response, is_late) = loop {
                    let response = exchange(address, &request, 1)?.remove(0);
                    self.keep_cookies(&step.client, &response);
                    if self.is_awaited(step, &response)? {
                        break (response, false);
                    }
                    if Instant::now() > deadline {
                        break (response, true);
                    }
                    sleep(PAUSE);
                };
                for (name, place) in &step.capture {
                    let value = capture(&response, place).with_context(|| format!("no {place} for {{{name}}}"))?;
                    self.names.insert(name, value);
                }
                let mut answer = self.record(step, &response, method == "HEAD");
                if is_late {
                    answer["waited in vain for"] = json!(step.until);
                }
                if !step.silent || is_late {
                    transcript.push(answer);
                }
            }
        }
        Ok(())
    }

    fn address_for(&self, step: &Step) -> Result<SocketAddr> {
        let Some(port) = &step.port else { return Ok(self.address) };
        Ok(SocketAddr::new(self.address.ip(), self.names.expand(port)?.parse()?))
    }

    fn request(&self, step: &Step, method: &str, path: &str) -> Result<Vec<u8>> {
        let mut target = self.names.expand(path)?;
        if !target.starts_with('/') {
            target.insert_str(0, "/api/v2/");
        }
        if !step.query.is_empty() {
            let pairs = step.query.iter().map(|(name, value)| Ok((name.clone(), self.names.expand(value)?)));
            target = format!("{target}?{}", url_encoded(&pairs.collect::<Result<Vec<_>>>()?));
        }
        let fields: Vec<_> = step
            .form
            .iter()
            .map(|(name, value)| {
                let text = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
                Ok((name.clone(), self.names.expand(&text)?))
            })
            .collect::<Result<_>>()?;
        let files: Vec<_> = step
            .files
            .iter()
            .map(|(name, content)| Ok((name.clone(), self.names.content(content)?)))
            .collect::<Result<_>>()?;

        let mut headers = BTreeMap::from([("Host".to_owned(), self.address_for(step)?.to_string())]);
        let body = if let Some(body) = &step.body {
            self.names.expand(body)?.into_bytes()
        } else if !files.is_empty() {
            headers.insert("Content-Type".to_owned(), format!("multipart/form-data; boundary={BOUNDARY}"));
            multipart(&fields, &files)
        } else {
            if !fields.is_empty() {
                headers.insert("Content-Type".to_owned(), "application/x-www-form-urlencoded".to_owned());
            }
            url_encoded(&fields).into_bytes()
        };
        if let Some(cookies) = self.cookies.get(&step.client).filter(|cookies| !cookies.is_empty()) {
            let pairs: Vec<_> = cookies.iter().map(|(name, value)| format!("{name}={value}")).collect();
            headers.insert("Cookie".to_owned(), pairs.join("; "));
        }
        for (name, value) in &step.headers {
            match value {
                Some(value) => headers.insert(name.clone(), self.names.expand(value)?),
                None => headers.remove(name),
            };
        }
        let headers: Vec<_> = headers.into_iter().collect();
        Ok(serialise(method, &target, &headers, &body))
    }

    fn keep_cookies(&mut self, client: &str, response: &Response) {
        for (_, cookie) in response.headers.iter().filter(|(name, _)| name == "set-cookie") {
            let pair = cookie.split(';').next().and_then(|pair| pair.split_once('='));
            let Some((name, value)) = pair else { continue };
            let jar = self.cookies.entry(client.to_owned()).or_default();
            if value.is_empty() {
                jar.remove(name);
            } else {
                jar.insert(name.to_owned(), value.to_owned());
            }
        }
    }

    fn is_awaited(&self, step: &Step, response: &Response) -> Result<bool> {
        if step.until.is_empty() {
            return Ok(true);
        }
        let Ok(body) = serde_json::from_slice::<Value>(&response.body) else { return Ok(false) };
        for (place, expected) in &step.until {
            let expected = match expected {
                Value::String(text) => self.names.expand(text)?.into(),
                other => other.clone(),
            };
            if find(&body, place) != Some(&expected) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn record(&self, step: &Step, response: &Response, is_head: bool) -> Value {
        let reader = Reader {
            names: &self.names,
            endpoint: step.action.endpoint().unwrap_or_default(),
            is_sorted: step.query.contains_key("sort"),
            in_transit: step.in_transit,
        };
        let mut body = reader.body(response);
        if !step.pick.is_empty() {
            for item in body.as_array_mut().into_iter().flatten().filter_map(Value::as_object_mut) {
                item.retain(|name, _| step.pick.contains(name));
            }
        }
        let mut answer = Map::new();
        answer.insert("body".to_owned(), body);
        answer.insert("do".to_owned(), step.action.to_string().into());
        answer.insert("headers".to_owned(), reader.headers(response, is_head));
        if let Some(note) = &step.note {
            answer.insert("note".to_owned(), note.as_str().into());
        }
        answer.insert("status".to_owned(), response.status.into());
        Value::Object(answer)
    }
}

fn serialise(method: &str, target: &str, headers: &[(String, String)], body: &[u8]) -> Vec<u8> {
    let mut request = format!("{method} {target} HTTP/1.1\r\n");
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    if !body.is_empty() || method == "POST" {
        request.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    [request.as_bytes(), b"\r\n", body].concat()
}

/// A JSON pointer in which `-1` is the last item of a list.
fn find<'a>(value: &'a Value, pointer: &str) -> Option<&'a Value> {
    pointer.split('/').skip(1).try_fold(value, |value, name| match value {
        Value::Array(items) if name == "-1" => items.last(),
        Value::Array(items) => items.get(name.parse::<usize>().ok()?),
        _ => value.get(name.replace("~1", "/").replace("~0", "~")),
    })
}

fn capture(response: &Response, place: &str) -> Option<String> {
    if let Some(header) = place.strip_prefix("header:") {
        return response.header(header).map(str::to_owned);
    }
    if place == "body" {
        return String::from_utf8(response.body.clone()).ok();
    }
    let body: Value = serde_json::from_slice(&response.body).ok()?;
    find(&body, place).map(|value| value.as_str().map_or_else(|| value.to_string(), str::to_owned))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_encoded() {
        assert_eq!(url_encoded(&[("a b".to_owned(), "&\u{e9}".to_owned())]), "a%20b=%26%C3%A9");
        let request = serialise("GET", "/..", &[("Host".to_owned(), "x".to_owned())], b"");
        assert_eq!(request, b"GET /.. HTTP/1.1\r\nHost: x\r\n\r\n");
    }
}
