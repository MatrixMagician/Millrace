//! Switches to the alternative speed limits by the clock. Ported from upstream's
//! `bandwidthscheduler.cpp`.

use jiff::ZonedDateTime;
use mr_config::{Value, Variant};

use crate::params::ScheduleDays;
use crate::settings::SessionSettings;

const HOUR: i32 = 60 * 60 * 1000;

/// Times are milliseconds since midnight, or -1 for one that does not exist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Schedule {
    start: i32,
    end: i32,
    days: ScheduleDays,
}

impl Schedule {
    pub fn read(settings: &SessionSettings) -> Self {
        let time = |name: &str, default_hour: i32| match settings
            .value(&format!("Preferences/Scheduler/{name}"), Value::Invalid)
        {
            Value::Variant(Variant::Time(time)) if (0..24 * HOUR).contains(&time) => time,
            Value::Variant(Variant::Time(_)) => -1,
            _ => default_hour * HOUR,
        };
        Self {
            start: time("start_time", 8),
            end: time("end_time", 20),
            days: settings.value("Preferences/Scheduler/days", ScheduleDays::EveryDay),
        }
    }

    /// `weekday` counts from Monday as 1. A schedule over midnight is the other way round: the day
    /// says when the time between end and start has the normal limits.
    fn is_alternative(self, now: i32, weekday: i32) -> bool {
        let is_over_midnight = self.start > self.end;
        let (first, last) = (self.start.min(self.end), self.start.max(self.end));
        let is_day = match self.days {
            ScheduleDays::EveryDay => true,
            ScheduleDays::Weekday => weekday <= 5,
            ScheduleDays::Weekend => weekday >= 6,
            day => day as i32 - ScheduleDays::Monday as i32 + 1 == weekday,
        };
        is_over_midnight != ((first..=last).contains(&now) && is_day)
    }

    pub fn is_alternative_now(self) -> bool {
        let now = ZonedDateTime::now();
        let seconds = (i32::from(now.hour()) * 60 + i32::from(now.minute())) * 60 + i32::from(now.second());
        self.is_alternative(seconds * 1000 + i32::from(now.millisecond()), now.weekday().to_monday_one_offset().into())
    }
}

#[cfg(test)]
mod tests {
    use super::{HOUR, Schedule, ScheduleDays};

    #[test]
    fn hours_and_days() {
        use ScheduleDays::{EveryDay, Sunday, Tuesday, Weekday, Weekend};
        const MONDAY: i32 = 1;
        const TUESDAY: i32 = 2;
        const SATURDAY: i32 = 6;
        const SUNDAY: i32 = 7;
        for (hours, days, weekday, now, expected) in [
            ((8, 20), EveryDay, MONDAY, 8 * HOUR, true),
            ((8, 20), EveryDay, MONDAY, 8 * HOUR - 1, false),
            ((8, 20), EveryDay, MONDAY, 20 * HOUR, true),
            ((8, 20), EveryDay, MONDAY, 20 * HOUR + 1, false),
            ((20, 8), EveryDay, MONDAY, 23 * HOUR, true),
            ((20, 8), EveryDay, MONDAY, 12 * HOUR, false),
            ((8, 20), Weekday, MONDAY, 12 * HOUR, true),
            ((8, 20), Weekday, SATURDAY, 12 * HOUR, false),
            ((8, 20), Weekend, SATURDAY, 12 * HOUR, true),
            ((8, 20), Weekend, MONDAY, 12 * HOUR, false),
            ((8, 20), Tuesday, TUESDAY, 12 * HOUR, true),
            ((8, 20), Tuesday, MONDAY, 12 * HOUR, false),
            ((8, 20), Sunday, SUNDAY, 12 * HOUR, true),
            // On other days, a schedule over midnight applies all day.
            ((20, 8), Tuesday, TUESDAY, 12 * HOUR, false),
            ((20, 8), Tuesday, MONDAY, 12 * HOUR, true),
        ] {
            let schedule = Schedule { start: hours.0 * HOUR, end: hours.1 * HOUR, days };
            assert_eq!(schedule.is_alternative(now, weekday), expected, "{schedule:?} {weekday} {now}");
        }
    }
}
