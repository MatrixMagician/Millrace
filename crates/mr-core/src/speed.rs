//! Ported from upstream's `speedmonitor.cpp`.

use std::collections::VecDeque;

const SAMPLES: usize = 30;

/// Bytes per second.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Speed {
    pub download: f64,
    pub upload: f64,
}

/// The latest transfer rates of a torrent, one per status update.
#[derive(Default)]
pub(crate) struct SpeedMonitor(VecDeque<(i32, i32)>);

impl SpeedMonitor {
    pub fn add(&mut self, download: i32, upload: i32) {
        if self.0.len() == SAMPLES {
            self.0.pop_front();
        }
        self.0.push_back((download, upload));
    }

    pub fn average(&self) -> Speed {
        if self.0.is_empty() {
            return Speed::default();
        }
        let count = self.0.len() as f64;
        let sum = |rate: fn(&(i32, i32)) -> i32| self.0.iter().map(|sample| f64::from(rate(sample))).sum::<f64>();
        Speed { download: sum(|sample| sample.0) / count, upload: sum(|sample| sample.1) / count }
    }

    pub fn reset(&mut self) {
        self.0.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::{Speed, SpeedMonitor};

    #[test]
    fn only_the_last_samples_count() {
        let mut speeds = SpeedMonitor::default();
        assert_eq!(speeds.average(), Speed::default());
        speeds.add(1_000_000, 0);
        for number in 0..30 {
            speeds.add(number, 2);
        }
        assert_eq!(speeds.average(), Speed { download: 14.5, upload: 2.0 });
        speeds.reset();
        assert_eq!(speeds.average(), Speed::default());
    }
}
