//! The host names of addresses. Ported from upstream's `src/base/net/reverseresolution.cpp`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;

const CACHE_SIZE: usize = 2048;
/// As many lookups as Qt runs at a time.
const MAX_WORKERS: usize = 20;

type Lookup = dyn Fn(IpAddr) -> Option<String> + Send + Sync;

/// Asks the resolver of the system, in the background, and remembers the answers. Cheap to clone.
#[derive(Clone)]
pub struct HostNames(Arc<Inner>);

struct Inner {
    lookup: Box<Lookup>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// With the time of the last use. An empty name is an answer too.
    known: HashMap<IpAddr, (String, u64)>,
    clock: u64,
    waiting: VecDeque<IpAddr>,
    /// Waiting or under way.
    pending: HashSet<IpAddr>,
    workers: usize,
}

impl State {
    fn insert(&mut self, address: IpAddr, name: String) {
        if self.known.len() >= CACHE_SIZE
            && let Some(oldest) = self.known.iter().min_by_key(|(_, (_, used))| *used).map(|(address, _)| *address)
        {
            self.known.remove(&oldest);
        }
        self.clock += 1;
        self.known.insert(address, (name, self.clock));
    }
}

impl Default for HostNames {
    fn default() -> Self {
        Self::with(|address| dns_lookup::lookup_addr(&address).ok())
    }
}

impl HostNames {
    fn with(lookup: impl Fn(IpAddr) -> Option<String> + Send + Sync + 'static) -> Self {
        Self(Arc::new(Inner { lookup: Box::new(lookup), state: Mutex::default() }))
    }

    /// The name if it is known by now. Empty while the lookup runs, and for an address without a name.
    pub fn resolve(&self, address: IpAddr) -> String {
        let mut state = self.0.state();
        state.clock += 1;
        let now = state.clock;
        if let Some((name, used)) = state.known.get_mut(&address) {
            *used = now;
            return name.clone();
        }
        if state.pending.insert(address) {
            state.waiting.push_back(address);
        }
        if !state.waiting.is_empty() && state.workers < MAX_WORKERS {
            let inner = Arc::clone(&self.0);
            // A thread of its own, because a lookup can take a minute and must not hold up the end of the
            // program. If there is none to be had, the next call tries again.
            if thread::Builder::new().name("host names".to_owned()).spawn(move || inner.work()).is_ok() {
                state.workers += 1;
            }
        }
        String::new()
    }
}

impl Inner {
    // Every change is complete before the lock is released.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn work(&self) {
        loop {
            let address = {
                let mut state = self.state();
                let Some(address) = state.waiting.pop_front() else {
                    state.workers -= 1;
                    return;
                };
                address
            };
            let name = (self.lookup)(address).filter(|name| *name != address.to_string()).unwrap_or_default();
            let mut state = self.state();
            state.pending.remove(&address);
            state.insert(address, name);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    use super::{CACHE_SIZE, HostNames, MAX_WORKERS};

    fn address(number: usize) -> IpAddr {
        Ipv4Addr::from_bits(0x0a00_0000 + u32::try_from(number).unwrap()).into()
    }

    fn wait(names: &HostNames) {
        for _ in 0..1000 {
            if names.0.state().pending.is_empty() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the lookups do not end");
    }

    #[test]
    fn asks_once_for_each_address() {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&asked);
        let names = HostNames::with(move |address| {
            log.lock().unwrap().push(address);
            match address.to_string().as_str() {
                "10.0.0.1" => Some("peer.test".to_owned()),
                // What some resolvers answer for an address without a name.
                "10.0.0.2" => Some("10.0.0.2".to_owned()),
                _ => None,
            }
        });
        for number in 1..=3 {
            assert_eq!(names.resolve(address(number)), "");
            wait(&names);
        }
        let resolved = [1, 2, 3].map(|number| names.resolve(address(number)));
        assert_eq!(resolved, ["peer.test", "", ""]);
        assert_eq!(*asked.lock().unwrap(), [1, 2, 3].map(address));
    }

    #[test]
    fn forgets_what_was_not_used_for_longest() {
        let count = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&count);
        let names = HostNames::with(move |address| {
            counter.fetch_add(1, Ordering::SeqCst);
            Some(format!("host-{address}"))
        });
        for number in 0..CACHE_SIZE {
            names.resolve(address(number));
        }
        wait(&names);
        let first = names.resolve(address(0));
        assert_eq!(first, "host-10.0.0.0");
        names.resolve(address(CACHE_SIZE));
        wait(&names);
        assert_eq!((names.resolve(address(0)), names.0.state().known.len()), (first, CACHE_SIZE));
        assert_eq!(count.load(Ordering::SeqCst), CACHE_SIZE + 1);
    }

    #[test]
    fn few_lookups_run_at_a_time() {
        let (release, gate) = mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let running = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&running);
        let names = HostNames::with(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            // Ends when the test drops the sender.
            let _ = gate.lock().unwrap().recv();
            None
        });
        for number in 0..MAX_WORKERS * 2 {
            // The second question does not lead to a second lookup.
            names.resolve(address(number));
            names.resolve(address(number));
        }
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(running.load(Ordering::SeqCst), MAX_WORKERS);
        drop(release);
        wait(&names);
        assert_eq!(running.load(Ordering::SeqCst), MAX_WORKERS * 2);
    }

    #[test]
    fn the_system_knows_this_computer() {
        let names = HostNames::default();
        names.resolve(Ipv4Addr::LOCALHOST.into());
        wait(&names);
        assert!(names.resolve(Ipv4Addr::LOCALHOST.into()).starts_with("localhost"));
    }
}
