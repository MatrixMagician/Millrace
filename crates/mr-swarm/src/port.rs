use std::io;
use std::net::TcpListener;
use std::ops::Range;
use std::sync::{Mutex, PoisonError};

const FIRST: u16 = 20_000;
const BLOCK: u16 = 100;
const BLOCKS: u16 = 120;

/// The ports of one test program. Others leave a block alone while its first port is taken.
struct Ports {
    marks: Vec<TcpListener>,
    blocks: Range<u16>,
    rest: Range<u16>,
}

impl Ports {
    const fn new() -> Self {
        Self { marks: Vec::new(), blocks: 0..BLOCKS, rest: 0..0 }
    }

    fn next(&mut self) -> io::Result<u16> {
        loop {
            if let Some(port) = self.rest.find(|port| TcpListener::bind(("::", *port)).is_ok()) {
                return Ok(port);
            }
            let block = self.blocks.next().ok_or(io::ErrorKind::AddrInUse)?;
            let first = FIRST + block * BLOCK;
            if let Ok(mark) = TcpListener::bind(("::", first)) {
                self.marks.push(mark);
                self.rest = first + 1..first + BLOCK;
            }
        }
    }
}

/// A port for a program that a test starts. It lies below those that the system hands out itself, so no
/// connection takes it before the program does. Tests that run at the same time get different ones, also
/// in different test programs.
pub fn free_port() -> io::Result<u16> {
    static PORTS: Mutex<Ports> = Mutex::new(Ports::new());
    PORTS.lock().unwrap_or_else(PoisonError::into_inner).next()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::{BLOCK, Ports};

    #[test]
    fn two_programs_never_get_the_same_port() {
        let mut programs = [Ports::new(), Ports::new()];
        let mut known = HashSet::new();
        // More than a block for each, in turns.
        for _ in 0..BLOCK * 2 {
            for ports in &mut programs {
                let port = ports.next().unwrap();
                assert!(known.insert(port), "{port}");
            }
        }
    }
}
