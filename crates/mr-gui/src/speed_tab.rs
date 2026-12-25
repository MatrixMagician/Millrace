//! The graph of the session's speeds. Ported from upstream's `speedwidget.cpp` and `speedplotview.cpp`.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gtk4::gio::{Menu, SimpleAction, SimpleActionGroup};
use gtk4::prelude::*;
use gtk4::{Align, DrawingArea, DropDown, Label, MenuButton, Orientation, Stack, cairo, glib};
use mr_config::SettingsStore;
use mr_core::SessionStatus;
use mr_net::{per_second, unit_name};

use crate::context_menu::opens;
use crate::texts::{Phrase, phrase, tr};

const ENABLED: &str = "SpeedWidget/Enabled";
const PERIOD: &str = "SpeedWidget/period";
const GRAPH: &str = "graph";
const NOTICE: &str = "notice";

type Sample = [i64; 10];
type Graph = (Phrase, fn(&SessionStatus) -> i64);

/// The numbers in the settings follow this order. Uploads are blue and downloads are green.
const GRAPHS: [Graph; 10] = [
    (phrase("SpeedWidget", "Total Upload", ""), |status| status.rates.upload),
    (phrase("SpeedWidget", "Total Download", ""), |status| status.rates.download),
    (phrase("SpeedWidget", "Payload Upload", ""), |status| status.payload_upload_rate),
    (phrase("SpeedWidget", "Payload Download", ""), |status| status.payload_download_rate),
    (phrase("SpeedWidget", "Overhead Upload", ""), |status| status.rates.overhead_upload),
    (phrase("SpeedWidget", "Overhead Download", ""), |status| status.rates.overhead_download),
    (phrase("SpeedWidget", "DHT Upload", ""), |status| status.rates.dht_upload),
    (phrase("SpeedWidget", "DHT Download", ""), |status| status.rates.dht_download),
    (phrase("SpeedWidget", "Tracker Upload", ""), |status| status.rates.tracker_upload),
    (phrase("SpeedWidget", "Tracker Download", ""), |status| status.rates.tracker_download),
];
const COLORS: [(f64, f64, f64); 2] = [(50.0 / 255.0, 153.0 / 255.0, 1.0), (134.0 / 255.0, 196.0 / 255.0, 63.0 / 255.0)];
/// Lines and gaps of each pair of graphs, in widths of the pen.
const DASHES: [&[f64]; 5] = [&[], &[4.0, 2.0], &[4.0, 2.0, 1.0, 2.0], &[4.0, 2.0, 1.0, 2.0, 1.0, 2.0], &[1.0, 2.0]];
const PEN: f64 = 1.5;

/// Title, minutes, and which of the averages has the samples.
const PERIODS: [(Phrase, u64, usize); 7] = [
    (phrase("SpeedWidget", "1 Minute", ""), 1, 0),
    (phrase("SpeedWidget", "5 Minutes", ""), 5, 0),
    (phrase("SpeedWidget", "30 Minutes", ""), 30, 1),
    (phrase("SpeedWidget", "3 Hours", ""), 180, 2),
    (phrase("SpeedWidget", "6 Hours", ""), 360, 2),
    (phrase("SpeedWidget", "12 Hours", ""), 720, 3),
    (phrase("SpeedWidget", "24 Hours", ""), 1440, 4),
];
/// How long the samples of each average last in minutes, and the seconds that one sample stands for.
const AVERAGES: [(u64, u64); 5] = [(5, 1), (30, 6), (360, 36), (720, 72), (1440, 144)];

struct Average {
    longest: Duration,
    resolution: Duration,
    total: Duration,
    sum: Sample,
    count: i64,
    samples: VecDeque<(Duration, Sample)>,
    last: Instant,
}

impl Average {
    fn new((minutes, seconds): (u64, u64), now: Instant) -> Self {
        Self {
            longest: Duration::from_secs(60 * minutes),
            resolution: Duration::from_secs(seconds),
            total: Duration::ZERO,
            sum: Sample::default(),
            count: 0,
            samples: VecDeque::new(),
            last: now,
        }
    }

    /// Returns whether there is a new sample. `interval` is the usual time between two calls.
    fn push(&mut self, sample: &Sample, now: Instant, interval: Duration) -> bool {
        self.count += 1;
        for (sum, value) in self.sum.iter_mut().zip(sample) {
            *sum += value;
        }
        // The system may have slept in between.
        let elapsed = (now - self.last).min(self.resolution.max(interval.mul_f64(1.25)));
        if elapsed < self.resolution {
            return false;
        }
        self.total += elapsed;
        // What stays is never shorter than the longest period, which would leave a gap in the graph.
        while let Some((oldest, _)) = self.samples.front().filter(|(oldest, _)| self.total >= self.longest + *oldest) {
            self.total -= *oldest;
            self.samples.pop_front();
        }
        self.samples.push_back((elapsed, self.sum.map(|sum| sum / self.count)));
        (self.sum, self.count, self.last) = (Sample::default(), 0, now);
        true
    }

    /// From the newest to the oldest, each with its age.
    fn recent(&self, period: Duration) -> impl Iterator<Item = (Duration, &Sample)> {
        let mut age = Duration::ZERO;
        self.samples.iter().rev().map_while(move |(duration, sample)| {
            let point = (age < period).then_some((age, sample));
            age += *duration;
            point
        })
    }
}

struct Plot {
    averages: RefCell<Vec<Average>>,
    is_shown: [Cell<bool>; 10],
    period: Cell<usize>,
}

pub struct SpeedTab {
    pub widget: Stack,
    area: DrawingArea,
    settings: Arc<SettingsStore>,
    plot: Rc<Plot>,
    latest: Cell<Sample>,
    interval: Cell<Duration>,
}

fn graph_key(number: usize) -> String {
    format!("SpeedWidget/graph_enable_{number}")
}

impl SpeedTab {
    pub fn new(settings: Arc<SettingsStore>) -> Rc<Self> {
        let now = Instant::now();
        let period = usize::try_from(settings.get(PERIOD, 1)).ok().filter(|period| *period < PERIODS.len());
        let plot = Rc::new(Plot {
            averages: RefCell::new(AVERAGES.iter().map(|average| Average::new(*average, now)).collect()),
            is_shown: std::array::from_fn(|number| Cell::new(settings.get(&graph_key(number), number < 2))),
            period: Cell::new(period.unwrap_or(1)),
        });
        let area = DrawingArea::builder().hexpand(true).vexpand(true).build();
        let drawn = Rc::clone(&plot);
        area.set_draw_func(move |area, context, width, height| {
            // An error stays in the context, which goes away after this.
            let _ = drawn.draw(area, context, width.into(), height.into());
        });

        let titles = PERIODS.map(|(title, ..)| title.tr());
        let periods = DropDown::from_strings(&titles.each_ref().map(|title| title.as_ref()));
        periods.set_selected(u32::try_from(plot.period.get()).unwrap_or(1));
        let (chosen, store, redrawn) = (Rc::clone(&plot), Arc::clone(&settings), area.clone());
        periods.connect_selected_notify(move |periods| {
            let period = usize::try_from(periods.selected()).unwrap_or(1).min(PERIODS.len() - 1);
            chosen.period.set(period);
            store.set(PERIOD, &i32::try_from(period).unwrap_or(1));
            redrawn.queue_draw();
        });
        let (menu, actions) = (Menu::new(), SimpleActionGroup::new());
        for (number, (title, _)) in GRAPHS.iter().enumerate() {
            let name = format!("graph-{number}");
            menu.append(Some(&title.tr()), Some(&format!("speed.{name}")));
            let action = SimpleAction::new_stateful(&name, None, &plot.is_shown[number].get().to_variant());
            let (toggled, store, redrawn) = (Rc::clone(&plot), Arc::clone(&settings), area.clone());
            action.connect_activate(move |action, _| {
                let is_shown = !toggled.is_shown[number].get();
                toggled.is_shown[number].set(is_shown);
                action.set_state(&is_shown.to_variant());
                store.set(&graph_key(number), &is_shown);
                redrawn.queue_draw();
            });
            actions.add_action(&action);
        }
        let line = gtk4::Box::new(Orientation::Horizontal, 6);
        line.append(
            &Label::builder().label(format!("<b>{}</b>", tr("SpeedWidget", "Period:"))).use_markup(true).build(),
        );
        line.append(&periods);
        line.append(&gtk4::Box::builder().hexpand(true).build());
        line.append(&MenuButton::builder().label(tr("SpeedWidget", "Select Graphs")).menu_model(&menu).build());
        let content = gtk4::Box::new(Orientation::Vertical, 3);
        content.append(&line);
        content.append(&area);

        let title = tr("PropertiesWidget", "Speed graphs are disabled");
        let way = tr("PropertiesWidget", "You can enable it in Advanced Options");
        let text = format!("<b>{title}</b>\n\n<a href=\"options\">{way}</a>");
        let notice = Label::builder().label(text).use_markup(true).justify(gtk4::Justification::Center);
        let notice = notice.valign(Align::Center).build();
        opens(&notice, "win.speed-options");
        let widget = Stack::new();
        widget.add_named(&content, Some(GRAPH));
        widget.add_named(&notice, Some(NOTICE));
        widget.insert_action_group("speed", Some(&actions));
        let interval = Cell::new(Duration::from_millis(1500));
        let tab = Rc::new(Self { widget, area, settings, plot, latest: Cell::default(), interval });
        tab.follow_settings();
        tab.wait();
        tab
    }

    pub fn update(&self, status: &SessionStatus) {
        self.latest.set(GRAPHS.map(|(_, rate)| rate(status)));
        if status.refresh_interval_ms > 0 {
            self.interval.set(Duration::from_millis(status.refresh_interval_ms));
        }
        self.follow_settings();
    }

    fn follow_settings(&self) -> bool {
        let is_enabled = self.settings.get(ENABLED, true);
        self.widget.set_visible_child_name(if is_enabled { GRAPH } else { NOTICE });
        is_enabled
    }

    /// The session tells only of changes, but the graph moves on without any.
    fn wait(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(self.interval.get(), move || {
            let Some(tab) = weak.upgrade() else { return };
            if tab.follow_settings() && tab.plot.push(&tab.latest.get(), Instant::now(), tab.interval.get()) {
                tab.area.queue_draw();
            }
            tab.wait();
        });
    }
}

impl Plot {
    /// Returns whether the graph looks different now.
    fn push(&self, sample: &Sample, now: Instant, interval: Duration) -> bool {
        let shown = PERIODS[self.period.get()].2;
        let mut has_changed = false;
        for (number, average) in self.averages.borrow_mut().iter_mut().enumerate() {
            has_changed |= average.push(sample, now, interval) && number == shown;
        }
        has_changed
    }

    fn draw(&self, area: &DrawingArea, context: &cairo::Context, width: f64, height: f64) -> Result<(), cairo::Error> {
        let (_, minutes, average) = PERIODS[self.period.get()];
        let period = Duration::from_secs(60 * minutes);
        let averages = self.averages.borrow();
        let average = &averages[average];
        let shown: Vec<usize> = (0..GRAPHS.len()).filter(|number| self.is_shown[*number].get()).collect();
        let values = average.recent(period).flat_map(|(_, sample)| shown.iter().map(|number| sample[*number]));
        let (scale, unit) = round_scale(values.max().unwrap_or(0));

        let text = area.color();
        let set_text_color = || {
            context.set_source_rgba(text.red().into(), text.green().into(), text.blue().into(), text.alpha().into());
        };
        let labels = [1.0, 0.75, 0.5, 0.25, 0.0].map(|part| {
            let layout = area.create_pango_layout(Some(&label(part * scale, unit)));
            let (width, height) = layout.pixel_size();
            (layout, f64::from(width), f64::from(height))
        });
        let line_height = labels[0].2;
        let labels_width = labels.iter().map(|(_, width, _)| *width).fold(0.0, f64::max);
        let (left, top, bottom) = (labels_width + 8.0, line_height + 4.0, height - 4.0);
        let (graph_width, graph_height) = ((width - left).max(1.0), (bottom - top).max(1.0));

        context.set_line_width(1.0);
        for (part, (layout, label_width, _)) in (0..).zip(&labels) {
            let y = top + f64::from(part) * 0.25 * graph_height;
            set_text_color();
            context.move_to(4.0 + labels_width - label_width, y - line_height);
            pangocairo::functions::show_layout(context, layout);
            context.set_source_rgba(0.5, 0.5, 0.5, 0.5);
            context.set_dash(&[4.0, 2.0], 0.0);
            context.move_to(0.0, y.floor() + 0.5);
            context.line_to(width, y.floor() + 0.5);
            context.stroke()?;
        }
        for part in 0..6 {
            let x = (left + f64::from(part) * graph_width / 6.0).floor() + 0.5;
            context.move_to(x, 0.0);
            context.line_to(x, height);
            context.stroke()?;
        }

        context.save()?;
        context.rectangle(left, top, graph_width, graph_height);
        context.clip();
        // The oldest sample is at the left edge.
        let newest = average.samples.back().map_or(Duration::ZERO, |(duration, _)| *duration);
        let per_second = graph_width / period.saturating_sub(newest).as_secs_f64().max(1.0);
        let per_byte = if scale > 0.0 { graph_height / (scale * 1024_f64.powi(unit)) } else { 0.0 };
        for number in &shown {
            set_pen(context, *number);
            for (age, sample) in average.recent(period) {
                let x = left + graph_width - age.as_secs_f64() * per_second;
                context.line_to(x, bottom - sample[*number] as f64 * per_byte);
            }
            context.stroke()?;
        }
        context.restore()?;

        let names: Vec<_> =
            shown.iter().map(|number| area.create_pango_layout(Some(&GRAPHS[*number].0.tr()))).collect();
        let legend_width = names.iter().map(|name| name.pixel_size().0).max().unwrap_or(0);
        let legend_height = 1.5 * line_height * names.len() as f64;
        // Lets the graph shine through behind the names, whether the theme is light or dark.
        let is_light = text.red() + text.green() + text.blue() < 1.5;
        let background = if is_light { 1.0 } else { 0.0 };
        context.set_source_rgba(background, background, background, 0.5);
        context.rectangle(left, 0.0, f64::from(legend_width) + 8.0, legend_height + 8.0);
        context.fill()?;
        for (line, (number, name)) in (0..).zip(shown.iter().zip(&names)) {
            let y = 4.0 + 1.5 * line_height * f64::from(line);
            set_pen(context, *number);
            context.move_to(left + 4.0, y);
            pangocairo::functions::show_layout(context, name);
            context.move_to(left + 4.0, y + line_height);
            context.line_to(left + 4.0 + f64::from(name.pixel_size().0), y + line_height);
            context.stroke()?;
        }
        Ok(())
    }
}

fn set_pen(context: &cairo::Context, number: usize) {
    let (red, green, blue) = COLORS[number % 2];
    context.set_source_rgb(red, green, blue);
    context.set_line_width(PEN);
    let dashes: Vec<f64> = DASHES[number / 2].iter().map(|length| length * PEN).collect();
    context.set_dash(&dashes, 0.0);
}

/// The top of the scale for a largest value, with the power of 1024 that is its unit. Its quarters look nice too.
fn round_scale(largest: i64) -> (f64, i32) {
    const STEPS: [f64; 9] = [1.2, 1.6, 2.0, 2.4, 2.8, 3.2, 4.0, 6.0, 8.0];
    let mut value = largest as f64;
    if largest <= 0 {
        return (0.0, 0);
    }
    if value <= 12.0 {
        return (12.0, 0);
    }
    let mut unit = 0;
    while value > 1024.0 {
        value /= 1024.0;
        unit += 1;
    }
    let rounded = if value > 100.0 {
        (value / 40.0).ceil() * 40.0
    } else if value > 10.0 {
        (value / 4.0).ceil() * 4.0
    } else {
        STEPS.into_iter().find(|step| value <= *step).unwrap_or(10.0)
    };
    (rounded, unit)
}

fn label(value: f64, unit: i32) -> String {
    const DECIMALS: [usize; 7] = [0, 1, 1, 2, 3, 3, 3];
    let unit = usize::try_from(unit).unwrap_or(DECIMALS.len()).min(DECIMALS.len() - 1);
    let (name, decimals) = (unit_name(unit) + &per_second(), DECIMALS[unit]);
    let decimals = if value < 10.0 { decimals } else { 0 };
    // Only 1040 needs a separator.
    let number = if value >= 1000.0 { format!("1,{:03.0}", value - 1000.0) } else { format!("{value:.decimals$}") };
    format!("{number}\u{a0}{name}")
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{Average, Sample, label, round_scale};

    fn sample(value: i64) -> Sample {
        [value; 10]
    }

    #[test]
    fn scales_have_nice_quarters() {
        let cases = [(0, (0.0, 0)), (5, (12.0, 0)), (13, (16.0, 0)), (101, (120.0, 0)), (1024, (1040.0, 0))];
        for (largest, scale) in cases.into_iter().chain([(1025, (1.2, 1)), (9 << 20, (10.0, 2)), (3 << 30, (3.2, 3))]) {
            assert_eq!(round_scale(largest), scale, "{largest}");
        }
        let labels =
            [(1040.0, 0), (780.0, 0), (1.2, 1), (0.9, 1), (16.0, 2), (0.0, 3)].map(|(value, unit)| label(value, unit));
        let labels = labels.map(|label| label.replace('\u{a0}', " "));
        assert_eq!(labels, ["1,040 B/s", "780 B/s", "1.2 KiB/s", "0.9 KiB/s", "16 MiB/s", "0.00 GiB/s"]);
    }

    #[test]
    fn a_sample_is_the_average_of_its_time() {
        let start = Instant::now();
        let at = |milliseconds| start + Duration::from_millis(milliseconds);
        let interval = Duration::from_millis(500);
        let mut average = Average::new((5, 1), start);
        assert!(!average.push(&sample(10), at(500), interval));
        assert!(average.push(&sample(20), at(1000), interval));
        // A minute of sleep counts as one second.
        assert!(average.push(&sample(40), at(61_000), interval));
        let recent: Vec<_> =
            average.recent(Duration::from_secs(60)).map(|(age, sample)| (age.as_secs(), sample[0])).collect();
        assert_eq!(recent, [(0, 40), (1, 15)]);
        assert_eq!(average.recent(Duration::from_secs(1)).count(), 1);
    }

    #[test]
    fn old_samples_go() {
        let start = Instant::now();
        let mut average = Average::new((5, 1), start);
        for second in 1..=1000 {
            average.push(&sample(1), start + Duration::from_secs(second), Duration::from_secs(1));
        }
        assert_eq!((average.samples.len(), average.total.as_secs()), (300, 300));
    }
}
