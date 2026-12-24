//! Reads files of addresses to refuse. Ported from upstream's `filterparserthread.cpp`, whose rules
//! for malformed lines it keeps, because real lists have many of them.

use std::cmp::Ordering;
use std::fs;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr};

use mr_config::Utf8Path;
use mr_engine::IpFilter;

use crate::{Log, LogKind};

const MAX_LOGGED_ERRORS: usize = 5;
const INVALID_P2B: &str = "Parsing Error: The filter file is not a valid PeerGuardian P2B file.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Address {
    V4(Ipv4Addr),
    V6(Ipv6Addr),
}

/// What is wrong with a line, in upstream's words.
type Problem = &'static str;

const MALFORMED: Problem = "";
const BAD_START: Problem = " Start IP of the range is malformed.";
const BAD_END: Problem = " End IP of the range is malformed.";
const MIXED: Problem = " One IP is IPv4 and the other is IPv6!";
const REVERSED: Problem = " End IP is lower than Start IP!";

/// Reads the file by the rules of its extension. A file that is missing or of another kind has no
/// addresses, as in upstream.
pub(crate) fn read(path: &Utf8Path, log: &Log) -> IpFilter {
    let extension = path.extension().unwrap_or_default().to_ascii_lowercase();
    let read_line = match extension.as_str() {
        "dat" => read_dat_line,
        "p2p" => read_p2p_line,
        "p2b" => |_: &str| Ok(None),
        _ => return IpFilter::default(),
    };
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            if error.kind() != io::ErrorKind::NotFound {
                log.add(LogKind::Critical, "I/O Error: Could not open IP filter file in read mode.");
            }
            return IpFilter::default();
        }
    };
    if extension == "p2b" { read_p2b(&bytes, log) } else { read_lines(&bytes, read_line, log) }
}

/// `None` for a line that says nothing.
type ReadLine = fn(&str) -> Result<Option<(Address, Address)>, Problem>;

fn read_lines(bytes: &[u8], read_line: ReadLine, log: &Log) -> IpFilter {
    let mut filter = IpFilter::default();
    let mut errors = 0;
    for (line, number) in String::from_utf8_lossy(bytes).lines().zip(1_usize..) {
        if line.starts_with('#') || line.starts_with("//") {
            continue;
        }
        let problem = match read_line(line) {
            Ok(None) => continue,
            Ok(Some((first, last))) => match add(&mut filter, first, last) {
                Ok(()) => continue,
                Err(problem) => problem,
            },
            Err(problem) => problem,
        };
        errors += 1;
        if errors <= MAX_LOGGED_ERRORS {
            log.add(LogKind::Critical, format!("IP filter line {number} is malformed.{problem}"));
        }
    }
    if errors > MAX_LOGGED_ERRORS {
        let text = format!("{} extra IP filter parsing errors occurred.", errors - MAX_LOGGED_ERRORS);
        log.add(LogKind::Critical, text);
    }
    filter
}

fn add(filter: &mut IpFilter, first: Address, last: Address) -> Result<(), Problem> {
    let order = match (first, last) {
        (Address::V4(first), Address::V4(last)) => first.cmp(&last),
        (Address::V6(first), Address::V6(last)) => first.cmp(&last),
        _ => return Err(MIXED),
    };
    if order == Ordering::Greater {
        return Err(REVERSED);
    }
    match (first, last) {
        (Address::V4(first), Address::V4(last)) => filter.v4.push(first..=last),
        (Address::V6(first), Address::V6(last)) => filter.v6.push(first..=last),
        _ => {}
    }
    Ok(())
}

/// `001.009.096.105 - 001.009.096.105 , 000 , Some organization`. Above 127, the number in the middle
/// lets the addresses through.
fn read_dat_line(line: &str) -> Result<Option<(Address, Address)>, Problem> {
    let mut parts = line.splitn(3, ',');
    let range = parts.next().unwrap_or_default();
    if parts.next().is_some_and(|access| leading_number(access) > 127) {
        return Ok(None);
    }
    let (first, last) = range.split_once('-').ok_or(MALFORMED)?;
    Ok(Some((parse(first.trim()).ok_or(BAD_START)?, parse(last.trim()).ok_or(BAD_END)?)))
}

/// `Some:Label:1.0.0.0-1.255.255.255`. The label and an IPv6 address both contain colons, so the
/// address starts after the first colon that has one behind it.
fn read_p2p_line(line: &str) -> Result<Option<(Address, Address)>, Problem> {
    let (head, last) = line.rsplit_once('-').ok_or(MALFORMED)?;
    if parse(head.trim()).is_some() {
        return Err(MALFORMED);
    }
    let first = head.match_indices(':').find_map(|(colon, _)| parse(head[colon + 1..].trim())).ok_or(MALFORMED)?;
    // Upstream does not accept spaces after the last address.
    Ok(Some((first, parse(last.trim_start()).ok_or(BAD_END)?)))
}

/// C's `strtol`, which reads as far as it can.
fn leading_number(text: &str) -> i64 {
    let text = text.trim_start();
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    let number = digits[..end].parse().unwrap_or(if end == 0 { 0 } else { i64::MAX });
    if text.starts_with('-') { -number } else { number }
}

fn parse(text: &str) -> Option<Address> {
    if let Some(address) = parse_v4(text) {
        return Some(Address::V4(address));
    }
    let address = text.split_once('%').map_or(text, |(address, _)| address);
    address.parse().ok().map(Address::V6)
}

/// Lists fill the numbers up with zeros. A missing number is 0, except the last.
fn parse_v4(text: &str) -> Option<Ipv4Addr> {
    let mut octets = [0; 4];
    let mut parts = text.split('.');
    for (index, octet) in octets.iter_mut().enumerate() {
        let part = parts.next()?;
        if part.is_empty() && index < 3 {
            continue;
        }
        let part = part.trim_start();
        *octet = part.strip_prefix('+').unwrap_or(part).parse().ok()?;
    }
    // Upstream stops reading at a fourth dot.
    Some(octets.into())
}

struct Input<'a>(&'a [u8]);

impl Input<'_> {
    fn number(&mut self) -> Option<u32> {
        let (bytes, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(u32::from_be_bytes(*bytes))
    }

    fn skip_name(&mut self) -> Option<()> {
        let end = self.0.iter().position(|byte| *byte == 0)?;
        self.0 = &self.0[end + 1..];
        Some(())
    }

    fn range(&mut self, filter: &mut IpFilter) -> Option<()> {
        let (first, last) = (Ipv4Addr::from(self.number()?), Ipv4Addr::from(self.number()?));
        // libtorrent has no defined result for a reversed range.
        if first <= last {
            filter.v4.push(first..=last);
        }
        Some(())
    }
}

/// Keeps what comes before the damage in a damaged file.
fn read_p2b(bytes: &[u8], log: &Log) -> IpFilter {
    let mut filter = IpFilter::default();
    if read_p2b_ranges(bytes, &mut filter).is_none() {
        log.add(LogKind::Critical, INVALID_P2B);
    }
    filter
}

fn read_p2b_ranges(bytes: &[u8], filter: &mut IpFilter) -> Option<()> {
    let (version, rest) = bytes.strip_prefix(b"\xFF\xFF\xFF\xFFP2B")?.split_first()?;
    let mut input = Input(rest);
    match version {
        1 | 2 => {
            while !input.0.is_empty() {
                input.skip_name()?;
                input.range(filter)?;
            }
        }
        3 => {
            for _ in 0..input.number()? {
                input.skip_name()?;
            }
            for _ in 0..input.number()? {
                let _name = input.number()?;
                input.range(filter)?;
            }
        }
        _ => return None,
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use mr_config::Utf8PathBuf;

    use super::{INVALID_P2B, read};
    use crate::Log;

    /// The ranges and the log of a file with this name.
    fn parse(name: &str, content: &[u8]) -> (Vec<String>, Vec<String>) {
        let directory = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::from_path_buf(directory.path().join(name)).unwrap();
        std::fs::write(&path, content).unwrap();
        let log = Log::default();
        let filter = read(&path, &log);
        let v4 = filter.v4.iter().map(|range| format!("{range:?}"));
        let ranges = v4.chain(filter.v6.iter().map(|range| format!("{range:?}"))).collect();
        (ranges, log.since(None).into_iter().map(|message| message.text).collect())
    }

    fn malformed(line: usize, problem: &str) -> String {
        format!("IP filter line {line} is malformed.{problem}")
    }

    #[test]
    fn dat_files() {
        let text = "# comment\r\n\
            001.009.096.105 - 001.009.096.105 , 000 , Some organization\r\n\
            // comment\n\
            2.0.0.0-2.0.0.255\n\
            3.0.0.0 - 3.0.0.1 , 127 , blocked, with a comma\n\
            4.0.0.0 - 4.0.0.1 , 128 , allowed\n\
            2001:db8::1 - 2001:db8::ff , 0 , v6\n\
            5..0.1 - 5.0.0.2.9 , , odd";
        let (ranges, log) = parse("a.DAT", text.as_bytes());
        let expected = [
            "1.9.96.105..=1.9.96.105",
            "2.0.0.0..=2.0.0.255",
            "3.0.0.0..=3.0.0.1",
            "5.0.0.1..=5.0.0.2",
            "2001:db8::1..=2001:db8::ff",
        ];
        assert_eq!(ranges, expected);
        assert_eq!(log, Vec::<String>::new());

        let text =
            "1.1.1.1\n1.1.1.256 - 2.2.2.2\n1.1.1.1 - x\n1.1.1.1 - ::1\n2.2.2.2 - 1.1.1.1\n\nnothing\n9.9.9.9-9.9.9.9\n";
        let (ranges, log) = parse("a.dat", text.as_bytes());
        assert_eq!(ranges, ["9.9.9.9..=9.9.9.9"]);
        let expected = [
            malformed(1, ""),
            malformed(2, " Start IP of the range is malformed."),
            malformed(3, " End IP of the range is malformed."),
            malformed(4, " One IP is IPv4 and the other is IPv6!"),
            malformed(5, " End IP is lower than Start IP!"),
            "2 extra IP filter parsing errors occurred.".to_owned(),
        ];
        assert_eq!(log, expected);
    }

    #[test]
    fn p2p_files() {
        let text =
            "Some:Org-Label:1.0.0.0-1.255.255.255\nMy:Company:Label:2001:db8::1-2001:db8::ff\n:3.0.0.0 - 3.0.0.1\n";
        let (ranges, log) = parse("a.p2p", text.as_bytes());
        assert_eq!(ranges, ["1.0.0.0..=1.255.255.255", "3.0.0.0..=3.0.0.1", "2001:db8::1..=2001:db8::ff"]);
        assert_eq!(log, Vec::<String>::new());
        let (ranges, log) = parse("a.p2p", b"1.0.0.0-1.0.0.1\nlabel\nlabel:x-1.0.0.1\nlabel:1.0.0.0-1.0.0.1 \n");
        assert_eq!(ranges, Vec::<String>::new());
        let end = " End IP of the range is malformed.";
        assert_eq!(log, [malformed(1, ""), malformed(2, ""), malformed(3, ""), malformed(4, end)]);
    }

    #[test]
    fn p2b_files() {
        const HEADER: &[u8] = b"\xFF\xFF\xFF\xFFP2B";
        let old =
            [HEADER, b"\x02one\0\x01\0\0\0\x01\0\0\xFFtwo\0\x02\0\0\x02\x02\0\0\x01\0\x03\0\0\0\x03\0\0\0"].concat();
        let expected = ["1.0.0.0..=1.0.0.255", "3.0.0.0..=3.0.0.0"];
        assert_eq!(parse("a.p2b", &old), (expected.map(str::to_owned).into(), Vec::new()));
        let new = [HEADER, b"\x03\0\0\0\x01one\0\0\0\0\x01\0\0\0\0\x01\0\0\0\x01\0\0\xFF"].concat();
        assert_eq!(parse("a.p2b", &new), (vec![expected[0].to_owned()], Vec::new()));
        // What comes before the damage counts.
        let invalid = vec![INVALID_P2B.to_owned()];
        assert_eq!(parse("a.p2b", &old[..old.len() - 1]), (vec![expected[0].to_owned()], invalid.clone()));
        for bytes in [&b""[..], b"text", HEADER, &[HEADER, b"\x04"].concat(), &new[..14]] {
            assert_eq!(parse("a.p2b", bytes), (Vec::new(), invalid.clone()), "{bytes:?}");
        }
    }

    #[test]
    fn other_files_have_no_addresses() {
        assert_eq!(parse("a.txt", b"1.1.1.1-1.1.1.1"), (Vec::new(), Vec::new()));
        let log = Log::default();
        assert_eq!(read("/nonexistent/a.dat".into(), &log), mr_engine::IpFilter::default());
        assert!(log.since(None).is_empty());
    }
}
