//! One plugin in a Lua state of its own. Ported from upstream's `plugin.cpp`.

use std::cell::Cell;
use std::cmp::Ordering;
use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::rc::Rc;
use std::time::{Duration, Instant};

use mlua::chunk::ChunkMode;
use mlua::{Function, HookTriggers, IntoLuaMulti, Lua, LuaOptions, StdLib, Value, VmState};
use mr_config::Utf8Path;

use crate::api::{self, Services, Text};

const MAX_SIZE: u64 = 1024 * 1024;
/// Ends a call that would not end by itself.
const TIMEOUT: Duration = Duration::from_secs(1);
const REMOVED: [&str; 11] = [
    "collectgarbage",
    "dofile",
    "getmetatable",
    "setmetatable",
    "load",
    "loadfile",
    "rawequal",
    "rawlen",
    "rawget",
    "rawset",
    "warn",
];

/// An error that a plugin catches is a text in upstream, and plugins join it to other texts.
const TEXT_ERRORS: &str = "
    local text, pcall, xpcall = ...
    local function convert(ok, ...)
        if ok then return ok, ... end
        return ok, text((...))
    end
    _G.pcall = function(...) return convert(pcall(...)) end
    for _, name in ipairs{'resume', 'close'} do
        local original = coroutine[name]
        coroutine[name] = function(...) return convert(original(...)) end
    end
    _G.xpcall = function(f, handler, ...)
        return xpcall(f, function(reason) return handler(text(reason)) end, ...)
    end
";

/// Two numbers, both required.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(i32, i32);

impl Version {
    fn parse(text: &str) -> Option<Self> {
        let (major, minor) = text.split_once('.')?;
        let version = Self(major.parse().ok()?, minor.parse().ok()?);
        (version.0 >= 0 && version.1 >= 0 && version.cmp(&Self(0, 0)) == Ordering::Greater).then_some(version)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}.{}", self.0, self.1)
    }
}

pub struct Plugin {
    lua: Lua,
    deadline: Rc<Cell<Instant>>,
    pub name: String,
    pub version: Version,
    pub is_invocable: bool,
}

impl Plugin {
    pub fn load(path: &Utf8Path, services: &Services) -> Result<Self, String> {
        Self::from_source(&read(path, MAX_SIZE)?, services)
    }

    pub fn from_source(source: &[u8], services: &Services) -> Result<Self, String> {
        // Upstream reads the file as a C string.
        let source = source.split(|byte| *byte == 0).next().unwrap_or_default();
        let (lua, deadline) = sandbox().map_err(|error| describe(&error))?;
        let run = |lua: &Lua| {
            let chunk = lua.load(source).set_name(String::from_utf8_lossy(source)).set_mode(ChunkMode::Text);
            chunk.exec()
        };
        run(&lua).map_err(|error| describe(&error))?;

        let text = |name: &str| lua.globals().raw_get(name).map_or(String::new(), |Text(text)| text);
        let name = text("NAME");
        if name.is_empty() {
            return Err("Plugin name is missing or invalid.".to_owned());
        }
        let version = Version::parse(&text("VERSION")).ok_or("Plugin version is missing or invalid.")?;
        // As upstream, the code outside of functions runs without these.
        api::register(&lua, services).map_err(|error| describe(&error))?;
        let mut plugin = Self { lua, deadline, name, version, is_invocable: false };
        plugin.is_invocable = plugin.function("invoke").is_some();
        Ok(plugin)
    }

    fn function(&self, name: &str) -> Option<Function> {
        match self.lua.globals().raw_get(name) {
            Ok(Value::Function(function)) => Some(function),
            _ => None,
        }
    }

    /// Does nothing if the plugin has no such function.
    pub fn call<A: IntoLuaMulti>(
        &self,
        name: &str,
        arguments: impl FnOnce(&Lua) -> mlua::Result<A>,
    ) -> Result<(), String> {
        let Some(function) = self.function(name) else { return Ok(()) };
        let arguments = arguments(&self.lua).map_err(|error| describe(&error))?;
        self.deadline.set(Instant::now() + TIMEOUT);
        function.call::<()>(arguments).map_err(|error| describe(&error))
    }
}

fn sandbox() -> mlua::Result<(Lua, Rc<Cell<Instant>>)> {
    let libraries = StdLib::STRING | StdLib::TABLE | StdLib::MATH | StdLib::UTF8 | StdLib::COROUTINE;
    let lua = Lua::new_with(libraries, LuaOptions::default())?;
    let globals = lua.globals();
    let text = lua.create_function(|lua, reason: Value| match reason {
        Value::Error(error) => lua.create_string(describe(&error)).map(Value::String),
        other => Ok(other),
    })?;
    let (pcall, xpcall): (Function, Function) = (globals.get("pcall")?, globals.get("xpcall")?);
    lua.load(TEXT_ERRORS).call::<()>((text, pcall, xpcall))?;
    for name in REMOVED {
        globals.set(name, Value::Nil)?;
    }
    globals.get::<mlua::Table>("string")?.set("dump", Value::Nil)?;

    let deadline = Rc::new(Cell::new(Instant::now() + TIMEOUT));
    let end = Rc::clone(&deadline);
    // Coroutines inherit it.
    lua.set_global_hook(HookTriggers::new().every_nth_instruction(100), move |_, _| {
        if Instant::now() > end.get() { Err(mlua::Error::runtime("Timed out.")) } else { Ok(VmState::Continue) }
    })?;
    Ok((lua, deadline))
}

/// The message alone, without a list of calls.
fn describe(error: &mlua::Error) -> String {
    let text = match error {
        mlua::Error::CallbackError { cause, .. } | mlua::Error::WithContext { cause, .. } => return describe(cause),
        mlua::Error::RuntimeError(text)
        | mlua::Error::MemoryError(text)
        | mlua::Error::SyntaxError { message: text, .. } => text.clone(),
        other => other.to_string(),
    };
    text.split("\nstack traceback:").next().unwrap_or_default().to_owned()
}

/// The texts are those of `Utils::IO::readFile`.
pub fn read(path: &Utf8Path, limit: u64) -> Result<Vec<u8>, String> {
    let describe = |what: &str, error: io::Error| format!("File {what} error. File: \"{path}\". Error: \"{error}\"");
    let file = File::open(path).map_err(|error| describe("open", error))?;
    let size = file.metadata().map_err(|error| describe("read", error))?.len();
    if size > limit {
        return Err(format!("File size exceeds limit. File: \"{path}\". File size: {size}. Size limit: {limit}"));
    }
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes).map_err(|error| describe("read", error))?;
    Ok(bytes)
}
