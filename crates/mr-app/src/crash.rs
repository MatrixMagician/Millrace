//! Reports crashes. Ported from `signalhandler.cpp` and `stacktrace.cpp` in upstream, which do all of this in the
//! handler of the signal. Here a new process of the same program does what is not safe there.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{Read, Write as _, stderr};
use std::os::unix::process::parent_id;
use std::process::ExitCode;

use addr2line::{Loader, demangle_auto};
use mr_config::SettingsStore;

use crate::options::Options;
use crate::run::{Interface, open_profile};
use crate::{UPSTREAM_VERSION, VERSION};

/// Followed by the name of the signal and the addresses of the stack. Only for the program itself.
const OPTION: &str = "--crash-report";

/// Makes SIGABRT and SIGSEGV print a report before they end the program.
pub fn watch() {
    let heading = format!(
        "\n\n*************************************************************\n\
        Please file a bug report at https://github.com/MatrixMagician/Millrace/issues and provide the following information:\n\n\
        Millrace version: {VERSION} (qBittorrent {UPSTREAM_VERSION})\n\n\
        Caught signal: "
    );
    mr_engine::report_crashes(&heading, OPTION);
}

/// Finishes the report if this process was started for that.
pub fn finish_report(arguments: &[String], interface: Option<&dyn Interface>) -> Option<ExitCode> {
    let [option, signal, addresses] = arguments else { return None };
    if option != OPTION {
        return None;
    }
    let maps = fs::read_to_string(format!("/proc/{}/maps", parent_id())).unwrap_or_default();
    let trace = describe(addresses, &maps);
    // The program may run without a terminal.
    let _ = write!(stderr(), "\n```\n{trace}```\n\n");
    if let Some(interface) = interface.filter(|interface| interface.open().is_ok()) {
        mr_i18n::init(&language().unwrap_or_default());
        interface.show_crash(signal, &trace);
    }
    Some(ExitCode::SUCCESS)
}

/// What the user has set in the program that crashed. Its arguments tell which profile it uses.
fn language() -> Option<String> {
    let arguments = fs::read(format!("/proc/{}/cmdline", parent_id())).ok()?;
    let arguments = String::from_utf8_lossy(&arguments);
    let arguments = arguments.split_terminator('\0').skip(1).map(str::to_owned);
    let options = Options::parse(arguments, |name| std::env::var(name).ok(), true).ok()?;
    let settings = SettingsStore::peek(open_profile(&options).ok()?.settings_path()).ok()?;
    Some(settings.get(mr_i18n::LOCALE, String::new()))
}

/// One line for each function, the innermost first, in the form of Boost. `maps` are those of the process.
fn describe(addresses: &str, maps: &str) -> String {
    let program = fs::read_link("/proc/self/exe").unwrap_or_default();
    let mut loaders = HashMap::new();
    let (mut trace, mut count) = (String::new(), 0);
    let mut add = |line: &str| {
        // Writing to a string cannot fail.
        let _ = writeln!(trace, "{count:2}# {line}");
        count += 1;
    };
    for text in addresses.split(',') {
        let address = text.strip_prefix("0x").and_then(|digits| u64::from_str_radix(digits, 16).ok());
        let Some((address, (start, file))) = address.and_then(|address| Some((address, find_file(maps, address)?)))
        else {
            add(text);
            continue;
        };
        let (loader, has_fixed_place) = loaders.entry(file).or_insert_with(|| {
            // An update may have replaced the file, but not what this process runs.
            let path = if program.as_os_str() == file { "/proc/self/exe" } else { file };
            (Loader::new(path).ok(), has_fixed_place(path))
        });
        let address = if *has_fixed_place { address } else { address - start };
        let lines = loader.as_ref().map(|loader| functions(loader, address)).unwrap_or_default();
        if lines.is_empty() {
            add(&format!("{text} in {file}"));
        }
        for line in lines {
            add(&if line.contains(" at ") { line } else { format!("{line} in {file}") });
        }
    }
    trace
}

/// Whether the addresses in the file are those in memory, as in some static programs.
fn has_fixed_place(path: &str) -> bool {
    let mut header = [0; 18];
    let is_read = File::open(path).and_then(|mut file| file.read_exact(&mut header)).is_ok();
    // The type `ET_EXEC`, in the byte order of all our targets.
    is_read && header[16..] == [2, 0]
}

/// The file that is mapped at the address, and where it starts.
fn find_file(maps: &str, address: u64) -> Option<(u64, &str)> {
    // `aaaae0000000-aaaae0010000 r-xp 00000000 fe:00 1234    /usr/bin/millrace`
    let mappings = maps.lines().filter_map(|line| {
        let (start, end) = line.split_once(' ')?.0.split_once('-')?;
        let file = &line[line.find('/')?..];
        Some((u64::from_str_radix(start, 16).ok()?, u64::from_str_radix(end, 16).ok()?, file))
    });
    let (_, _, file) = mappings.clone().find(|(start, end, _)| (*start..*end).contains(&address))?;
    mappings.filter(|(_, _, other)| *other == file).map(|(start, _, _)| (start, file)).min()
}

/// The function at the address, after those that the compiler has put into it.
fn functions(loader: &Loader, address: u64) -> Vec<String> {
    let mut lines = Vec::new();
    if let Ok(mut frames) = loader.find_frames(address) {
        while let Ok(Some(frame)) = frames.next() {
            let Some(function) = &frame.function else { continue };
            let Ok(name) = function.demangle() else { continue };
            let place = frame.location.and_then(|place| Some(format!(" at {}:{}", place.file?, place.line?)));
            lines.push(format!("{name}{}", place.unwrap_or_default()));
        }
    }
    if lines.is_empty() {
        lines.extend(loader.find_symbol(address).map(|name| demangle_auto(name.into(), None).into_owned()));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::{describe, find_file};

    const MAPS: &str = "\
aaaa00000000-aaaa00001000 r--p 00000000 fe:00 12    /opt/my programs/millrace
aaaa00001000-aaaa00003000 r-xp 00001000 fe:00 12    /opt/my programs/millrace
aaaa00003000-aaaa00004000 rw-p 00000000 00:00 0     [heap]
ffff00000000-ffff00001000 r-xp 00000000 fe:00 13    /usr/lib/libc.so.6 (deleted)
";

    #[test]
    fn addresses_belong_to_files() {
        assert_eq!(find_file(MAPS, 0xaaaa_0000_2fff), Some((0xaaaa_0000_0000, "/opt/my programs/millrace")));
        assert_eq!(find_file(MAPS, 0xffff_0000_0010), Some((0xffff_0000_0000, "/usr/lib/libc.so.6 (deleted)")));
        assert_eq!(find_file(MAPS, 0xaaaa_0000_3000), None);
        assert_eq!(find_file(MAPS, 0x10), None);
    }

    #[test]
    fn unknown_functions_show_their_address() {
        let trace = describe("0xaaaa00001000,0x10,nonsense", MAPS);
        assert_eq!(trace, " 0# 0xaaaa00001000 in /opt/my programs/millrace\n 1# 0x10\n 2# nonsense\n");
    }
}
