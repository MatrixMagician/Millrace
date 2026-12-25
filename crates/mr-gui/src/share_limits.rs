//! The fields for share limits. Ported from upstream's `torrentsharelimitswidget.cpp`.

use std::borrow::Cow;
use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{DropDown, Grid, Label, SpinButton, StringList};
use mr_core::{ShareLimitAction, ShareLimits, ShareLimitsMode};

use crate::texts::{fill, tr, tr_as};

const DEFAULT: u32 = 0;
const UNLIMITED: u32 = 1;
const ASSIGNED: u32 = 2;
const MODES: [ShareLimitsMode; 3] = [ShareLimitsMode::Default, ShareLimitsMode::MatchAny, ShareLimitsMode::MatchAll];
const ACTIONS: [ShareLimitAction; 5] = [
    ShareLimitAction::Default,
    ShareLimitAction::Stop,
    ShareLimitAction::Remove,
    ShareLimitAction::RemoveWithContent,
    ShareLimitAction::EnableSuperSeeding,
];

fn mode_name(mode: ShareLimitsMode) -> Cow<'static, str> {
    match mode {
        ShareLimitsMode::Default => tr("TorrentShareLimitsWidget", "Default"),
        ShareLimitsMode::MatchAny => tr("TorrentShareLimitsWidget", "Match any limit"),
        ShareLimitsMode::MatchAll => tr("TorrentShareLimitsWidget", "Match all the limits"),
    }
}

fn action_name(action: ShareLimitAction) -> Cow<'static, str> {
    match action {
        ShareLimitAction::Default => tr("TorrentShareLimitsWidget", "Default"),
        ShareLimitAction::Stop => tr("TorrentShareLimitsWidget", "Stop torrent"),
        ShareLimitAction::Remove => tr("TorrentShareLimitsWidget", "Remove torrent"),
        ShareLimitAction::RemoveWithContent => tr("TorrentShareLimitsWidget", "Remove torrent and its content"),
        ShareLimitAction::EnableSuperSeeding => tr("TorrentShareLimitsWidget", "Enable super seeding for torrent"),
    }
}

/// What is chosen in the fields. `None` stands for torrents with different limits.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ChosenLimits {
    pub ratio: Option<f64>,
    pub seeding_minutes: Option<i32>,
    pub inactive_seeding_minutes: Option<i32>,
    pub mode: Option<ShareLimitsMode>,
    pub action: Option<ShareLimitAction>,
}

impl ChosenLimits {
    /// Without what was the same `before`.
    pub fn changes(&self, before: &Self) -> Self {
        fn changed<T: PartialEq>(after: Option<T>, before: Option<T>) -> Option<T> {
            if after == before { None } else { after }
        }
        Self {
            ratio: changed(self.ratio, before.ratio),
            seeding_minutes: changed(self.seeding_minutes, before.seeding_minutes),
            inactive_seeding_minutes: changed(self.inactive_seeding_minutes, before.inactive_seeding_minutes),
            mode: changed(self.mode, before.mode),
            action: changed(self.action, before.action),
        }
    }

    pub fn or(&self, limits: ShareLimits) -> ShareLimits {
        ShareLimits {
            ratio: self.ratio.unwrap_or(limits.ratio),
            seeding_minutes: self.seeding_minutes.unwrap_or(limits.seeding_minutes),
            inactive_seeding_minutes: self.inactive_seeding_minutes.unwrap_or(limits.inactive_seeding_minutes),
            mode: self.mode.unwrap_or(limits.mode),
            action: self.action.unwrap_or(limits.action),
        }
    }
}

/// One limit. The number is hidden while there is none to show.
struct Limit {
    choice: DropDown,
    number: SpinButton,
    /// What the user assigned, kept while another choice is selected.
    assigned: Cell<f64>,
    default: Cell<f64>,
}

impl Limit {
    fn new(grid: &Grid, row: i32, label: &str, unit: &str, number: SpinButton, assigned: f64) -> Rc<Self> {
        let choice = DropDown::from_strings(&[
            &tr("TorrentShareLimitsWidget", "Default"),
            &tr("TorrentShareLimitsWidget", "Unlimited"),
            &tr("TorrentShareLimitsWidget", "Set to"),
        ]);
        let value = gtk4::Box::builder().spacing(4).build();
        value.append(&number);
        value.append(&Label::new(Some(unit.trim_start())));
        grid.attach(&Label::builder().label(label).xalign(0.0).build(), 0, row, 1, 1);
        grid.attach(&choice, 1, row, 1, 1);
        grid.attach(&value, 2, row, 1, 1);
        number.bind_property("visible", &value, "visible").build();
        let limit = Rc::new(Self { choice, number, assigned: Cell::new(assigned), default: Cell::new(-1.0) });
        let weak = Rc::downgrade(&limit);
        limit.choice.connect_selected_notify(move |_| {
            weak.upgrade().inspect(|limit| limit.show());
        });
        let weak = Rc::downgrade(&limit);
        limit.number.connect_value_changed(move |number| {
            if let Some(limit) = weak.upgrade().filter(|limit| limit.choice.selected() == ASSIGNED) {
                limit.assigned.set(number.value());
            }
        });
        limit.show();
        limit
    }

    fn show(&self) {
        let is_assigned = self.choice.selected() == ASSIGNED;
        let value = match self.choice.selected() {
            ASSIGNED => self.assigned.get(),
            DEFAULT => self.default.get(),
            _ => -1.0,
        };
        self.number.set_sensitive(is_assigned);
        self.number.set_visible(value >= 0.0);
        if value >= 0.0 {
            self.number.set_value(value);
        }
    }

    fn set(&self, value: f64) {
        if value >= 0.0 {
            self.assigned.set(value);
        }
        let choice = match value {
            value if value == f64::from(ShareLimits::INHERIT) => DEFAULT,
            value if value == f64::from(ShareLimits::UNLIMITED) => UNLIMITED,
            _ => ASSIGNED,
        };
        self.choice.set_selected(choice);
        self.show();
    }

    fn get(&self) -> Option<f64> {
        match self.choice.selected() {
            ASSIGNED => {
                // Takes over a number that is still being typed.
                self.number.update();
                Some(self.number.value())
            }
            UNLIMITED => Some(f64::from(ShareLimits::UNLIMITED)),
            DEFAULT => Some(f64::from(ShareLimits::INHERIT)),
            _ => None,
        }
    }
}

pub struct ShareLimitFields {
    pub widget: Grid,
    ratio: Rc<Limit>,
    seeding: Rc<Limit>,
    inactive: Rc<Limit>,
    mode: DropDown,
    action: DropDown,
}

impl ShareLimitFields {
    pub fn new() -> Self {
        let grid = Grid::builder().row_spacing(6).column_spacing(6).build();
        let minutes = || SpinButton::with_range(0.0, 9_999_999.0, 1.0);
        let ratio = SpinButton::with_range(0.0, f64::from(i32::MAX), 0.05);
        ratio.set_digits(2);
        let ratio = Limit::new(&grid, 0, &tr("TorrentShareLimitsWidget", "Ratio:"), "", ratio, 1.0);
        let seeding = Limit::new(
            &grid,
            1,
            &tr("TorrentShareLimitsWidget", "Seeding time:"),
            &tr("TorrentShareLimitsWidget", " min"),
            minutes(),
            1440.0,
        );
        let inactive = Limit::new(
            &grid,
            2,
            &tr("TorrentShareLimitsWidget", "Inactive seeding time:"),
            &tr("TorrentShareLimitsWidget", " min"),
            minutes(),
            1440.0,
        );
        let mode = DropDown::from_strings(&MODES.map(mode_name).each_ref().map(AsRef::as_ref));
        let action = DropDown::from_strings(&ACTIONS.map(action_name).each_ref().map(AsRef::as_ref));
        for (row, label, choice) in [
            (3, &tr("TorrentShareLimitsWidget", "Mode:"), &mode),
            (4, &tr("TorrentShareLimitsWidget", "Action when the limit is reached:"), &action),
        ] {
            grid.attach(&Label::builder().label(&**label).xalign(0.0).build(), 0, row, 1, 1);
            grid.attach(choice, 1, row, 2, 1);
        }
        Self { widget: grid, ratio, seeding, inactive, mode, action }
    }

    /// What applies where nothing is chosen, either from a category or from the session.
    pub fn set_defaults(&self, defaults: ShareLimits, are_from_category: bool) {
        let (name, with_mode, with_action) = if are_from_category {
            (
                tr("TorrentShareLimitsWidget", "From category"),
                tr_as("TorrentShareLimitsWidget", "From category (%1)", "From category (share limits mode)"),
                tr_as("TorrentShareLimitsWidget", "From category (%1)", "From category (share limit action)"),
            )
        } else {
            (
                tr("TorrentShareLimitsWidget", "Default"),
                tr_as("TorrentShareLimitsWidget", "Default (%1)", "Default (share limits mode)"),
                tr_as("TorrentShareLimitsWidget", "Default (%1)", "Default (share limit action)"),
            )
        };
        for (limit, value) in [
            (&self.ratio, defaults.ratio),
            (&self.seeding, defaults.seeding_minutes.into()),
            (&self.inactive, defaults.inactive_seeding_minutes.into()),
        ] {
            limit.default.set(value);
            rename_first(&limit.choice, &name);
            limit.show();
        }
        let mode = match defaults.mode {
            ShareLimitsMode::Default => name.to_string(),
            mode => fill(&with_mode, &[&mode_name(mode)]),
        };
        rename_first(&self.mode, &mode);
        let action = match defaults.action {
            ShareLimitAction::Default => name.to_string(),
            action => fill(&with_action, &[&action_name(action)]),
        };
        rename_first(&self.action, &action);
    }

    pub fn set(&self, limits: ShareLimits) {
        self.ratio.set(limits.ratio);
        self.seeding.set(limits.seeding_minutes.into());
        self.inactive.set(limits.inactive_seeding_minutes.into());
        self.mode.set_selected(MODES.iter().zip(0..).find(|(mode, _)| **mode == limits.mode).map_or(0, |(_, at)| at));
        let action = ACTIONS.iter().zip(0..).find(|(action, _)| **action == limits.action);
        self.action.set_selected(action.map_or(0, |(_, at)| at));
    }

    /// Where the limits differ, the field gets one more entry that says so. GTK always selects an entry.
    pub fn set_shared(&self, limits: impl Iterator<Item = ShareLimits> + Clone) {
        let Some(first) = limits.clone().next() else { return };
        let differs =
            |is_other: fn(&ShareLimits, &ShareLimits) -> bool| limits.clone().any(|limits| is_other(&limits, &first));
        let ratios = differs(|a, b| a.ratio != b.ratio);
        let seeding = differs(|a, b| a.seeding_minutes != b.seeding_minutes);
        let inactive = differs(|a, b| a.inactive_seeding_minutes != b.inactive_seeding_minutes);
        // The number of one torrent is no proposal for all of them.
        let common = |differs, minutes| if differs { ShareLimits::INHERIT } else { minutes };
        self.set(ShareLimits {
            ratio: if ratios { ShareLimits::INHERIT.into() } else { first.ratio },
            seeding_minutes: common(seeding, first.seeding_minutes),
            inactive_seeding_minutes: common(inactive, first.inactive_seeding_minutes),
            ..first
        });
        for (differs, choice) in [
            (ratios, &self.ratio.choice),
            (seeding, &self.seeding.choice),
            (inactive, &self.inactive.choice),
            (differs(|a, b| a.mode != b.mode), &self.mode),
            (differs(|a, b| a.action != b.action), &self.action),
        ] {
            if let Some(names) = choice.model().and_downcast::<StringList>().filter(|_| differs) {
                names.append("≠");
                choice.set_selected(names.n_items() - 1);
            }
        }
    }

    pub fn chosen(&self) -> ChosenLimits {
        ChosenLimits {
            ratio: self.ratio.get(),
            // The fields allow whole numbers up to 9999999 only.
            seeding_minutes: self.seeding.get().map(|minutes| minutes as i32),
            inactive_seeding_minutes: self.inactive.get().map(|minutes| minutes as i32),
            mode: MODES.get(self.mode.selected() as usize).copied(),
            action: ACTIONS.get(self.action.selected() as usize).copied(),
        }
    }

    pub fn get(&self) -> ShareLimits {
        self.chosen().or(ShareLimits::default())
    }
}

fn rename_first(choice: &DropDown, name: &str) {
    let Some(names) = choice.model().and_downcast::<StringList>() else { return };
    let selected = choice.selected();
    names.splice(0, 1, &[name]);
    // The new entry would lose the selection of the old one.
    choice.set_selected(selected);
}
