//! The pages of the options. Ported from upstream's `optionsdialog.cpp` and `optionsdialog.ui`.

use gtk4::prelude::*;
use gtk4::{Button, DropDown, Grid, Label, Orientation, SpinButton};
use mr_webapi::LANGUAGES;

use crate::add_dialog::{framed, row};
use crate::appearance::{THEME, USES_THEME};
use crate::number_field::name_least;
use crate::option_fields::{Fields, Numbers, Place, follow, spin_button};
use crate::path_field::PathField;

use Place::{Flag, Not, Number, Shared, Text};

const DOUBLE_CLICKS: [(&str, i32); 5] = [
    ("Start / stop torrent", 0),
    ("Open destination folder", 1),
    ("Preview file, otherwise open destination folder", 2),
    ("Open torrent options dialog", 3),
    ("No action", 4),
];
const RATES: Numbers = Numbers::new(0, 2_000_000).times(1024);

pub fn column() -> gtk4::Box {
    gtk4::Box::new(Orientation::Vertical, 6)
}

pub fn label(text: &str) -> Label {
    Label::builder().label(text).xalign(0.0).build()
}

pub fn append(target: &gtk4::Box, children: &[&dyn AsRef<gtk4::Widget>]) {
    children.iter().for_each(|child| target.append(child.as_ref()));
}

/// Fields below each other with their titles in front.
pub fn table(lines: &[(&str, &dyn AsRef<gtk4::Widget>)]) -> Grid {
    let grid = Grid::builder().row_spacing(6).column_spacing(6).build();
    for (line, (title, field)) in (0..).zip(lines) {
        grid.attach(&label(title), 0, line, 1, 1);
        grid.attach(field.as_ref(), 1, line, 1, 1);
    }
    grid
}

pub fn with_unit(field: &SpinButton, unit: &str) -> gtk4::Box {
    row(&[field.upcast_ref(), label(unit).upcast_ref()])
}

/// The language that stands for a locale such as `de_DE`. Ported from `OptionsDialog::setLocale`.
fn language(locale: &str) -> &'static str {
    let known = |name: &str| LANGUAGES.iter().map(|(code, _)| *code).find(|code| *code == name);
    let lower = locale.to_lowercase();
    // The names of these languages do not follow from the locale.
    let special = match lower.split(['_', '-', '@', '.']).next().unwrap_or_default() {
        "uz" => Some("uz@Latn"),
        "az" => Some("az@latin"),
        "sr" if lower.contains("latin") => Some("sr@latin"),
        _ if lower.starts_with("eo") => Some("eo"),
        _ if lower.starts_with("ltg") => Some("ltg"),
        _ => None,
    };
    special.or_else(|| known(locale)).or_else(|| known(locale.split('_').next()?)).unwrap_or("en")
}

pub fn behavior(fields: &Fields) -> gtk4::Box {
    let page = column();

    let interface = column();
    let languages: Vec<_> = LANGUAGES.iter().map(|(code, name)| (*name, *code)).collect();
    let locale = fields.choice_from(Shared("locale"), &languages, language(&fields.string(Shared("locale"))).into());
    let schemes = [("Dark", "Dark"), ("Light", "Light"), ("System", "System")];
    let scheme = fields.choice(Text("Appearance/ColorScheme", "System"), &schemes);
    let system_icons =
        fields.check(Flag("Preferences/Advanced/useSystemIconTheme", false), "Use icons from system theme");
    let restart = label("Changing Interface settings requires application restart");
    let kinds = &[("Millrace UI Theme file (config.json)", &["config.json"] as &[_])];
    let file = fields.path(Text(THEME, ""), PathField::for_file("Select Millrace UI Theme file", kinds));
    let theme = table(&[("UI Theme file:", &file.widget)]);
    let (theme, uses_theme) = fields.group(Flag(USES_THEME, false), "Use custom UI Theme", &theme);
    let customize = Button::builder().label("Customize UI Theme...").action_name("options.customize-theme").build();
    // The action decides whether the button itself can be used.
    let customize = row(&[customize.upcast_ref()]);
    uses_theme.bind_property("active", &customize, "sensitive").sync_create().invert_boolean().build();
    append(&interface, &[&restart, &table(&[("Language:", &locale), ("Color scheme:", &scheme)])]);
    append(&interface, &[&theme, &system_icons, &customize]);
    page.append(&framed("Interface", &interface));

    let list = column();
    let confirms = fields.check(Shared("confirm_torrent_deletion"), "Confirm when deleting torrents");
    confirms.set_tooltip_text(Some("Shows a confirmation dialog upon torrent deletion"));
    let stripes = fields.check(Flag("Preferences/General/AlternatingRowColors", true), "Use alternating row colors");
    let colors = fields
        .check(Flag("GUI/TransferList/UseTorrentStatesColors", true), "Use different text colors by torrent states");
    let bars = fields
        .check(Flag("GUI/TransferList/ProgressBarFollowsTextColor", false), "Make progress bars follow text colors");
    follow(&colors, &bars);
    let hides = fields.check(Flag("Preferences/General/HideZeroValues", false), "Hide zero and infinity values");
    let when = fields
        .choice(Number("Preferences/General/HideZeroComboValues", 0), &[("Always", 0), ("Stopped torrents only", 1)]);
    follow(&hides, &when);
    let action = |key, default: i32| {
        let place = Number(key, default);
        let saved = fields.load(place);
        let is_known = DOUBLE_CLICKS.iter().any(|(_, action)| saved == *action);
        fields.choice_from(place, &DOUBLE_CLICKS, if is_known { saved } else { default.into() })
    };
    let clicks = table(&[
        ("Downloading torrents:", &action("Preferences/Downloads/DblClOnTorDl", 0)),
        ("Completed torrents:", &action("Preferences/Downloads/DblClOnTorFn", 1)),
    ]);
    let empty = fields.check(Flag("TransferListFilters/HideZeroStatusFilters", false), "Auto hide zero status filters");
    let separate = fields.check(
        Flag("TransferListFilters/SeparateTrackerStatusFilter", false),
        "Use separate \"Tracker status\" filter",
    );
    separate.set_tooltip_text(Some(
        "Use separate \"Tracker status\" filter. Otherwise it gets merged with \"Trackers\" filter.",
    ));
    let zeros = row(&[hides.upcast_ref(), when.upcast_ref()]);
    append(&list, &[&confirms, &stripes, &colors, &bars, &zeros]);
    append(&list, &[&framed("Action on double-click", &clicks), &empty, &separate]);
    page.append(&framed("Transfer List", &list));

    let drag = fields.check(Flag("Preferences/General/TorrentContentDragEnabled", false), "Drag content from Millrace");
    drag.set_tooltip_text(Some("Replaces multi-selection (hold Alt key to invert)"));
    page.append(&framed("Torrent Content View", &drag));

    let status = column();
    let space =
        fields.check(Flag("Preferences/General/StatusbarFreeDiskSpaceDisplayed", false), "Show free disk space");
    append(&status, &[&space, &fields.check(Shared("status_bar_external_ip"), "Show external IP")]);
    page.append(&framed("Status Bar", &status));
    page.append(&framed("Desktop", &desktop(fields)));

    let power = column();
    for (key, title) in [
        ("Preferences/General/PreventFromSuspendWhenDownloading", "Inhibit system sleep when torrents are downloading"),
        ("Preferences/General/PreventFromSuspendWhenSeeding", "Inhibit system sleep when torrents are seeding"),
    ] {
        power.append(&fields.check(Flag(key, false), title));
    }
    page.append(&framed("Power Management", &power));
    page.append(&log_files(fields));
    page.append(&fields.check(Shared("performance_warning"), "Log performance warnings"));
    page
}

fn desktop(fields: &Fields) -> gtk4::Box {
    let desktop = column();
    let splash = fields.check(Not("Preferences/General/NoSplashScreen", true), "Show splash screen on start up");
    let states = [("Normal", "Normal"), ("Minimized", "Minimized"), ("Hidden", "Hidden")];
    let state = fields.choice(Text("GUI/StartUpWindowState", "Normal"), &states);
    let exit =
        fields.check(Flag("Preferences/General/ExitConfirm", true), "Confirmation on exit when torrents are active");
    exit.set_tooltip_text(Some("Shows a confirmation dialog when exiting with active torrents"));
    let auto_exit = fields
        .check(Not("ShutdownConfirmDlg/DontConfirmAutoExit", false), "Confirmation on auto-exit when downloads finish");
    let tray = column();
    let minimize =
        fields.check(Flag("Preferences/General/MinimizeToTray", false), "Minimize Millrace to notification area");
    minimize.set_tooltip_text(Some(
        "When minimizing, the main window is closed and must be reopened from the systray icon",
    ));
    let close = fields.check(Flag("Preferences/General/CloseToTray", true), "Close Millrace to notification area");
    close.set_tooltip_text(Some("The systray icon will still be visible when closing the main window"));
    let styles = [("Normal", "Normal"), ("Monochrome", "Monochrome")];
    let style = fields.choice(Text("Appearance/TrayIconStyle", "Normal"), &styles);
    append(&tray, &[&minimize, &close, &table(&[("Tray icon style:", &style)])]);
    let shows_tray = Flag("Preferences/General/SystrayEnabled", true);
    let (tray, _) = fields.group(shows_tray, "Show Millrace in notification area", &tray);
    append(&desktop, &[&splash, &table(&[("Window state on start up:", &state)]), &exit, &auto_exit, &tray]);
    desktop
}

fn log_files(fields: &Fields) -> gtk4::Frame {
    let files = column();
    let path = fields.path(Shared("file_log_path"), PathField::new("Choose a save directory"));
    let backup = fields.check(Shared("file_log_backup_enabled"), "Backup the log file after:");
    backup.set_tooltip_text(Some("Creates an additional log file after the log file reaches the specified file size"));
    let size = fields.number(Shared("file_log_max_size"), Numbers::new(1, 1_024_000));
    follow(&backup, &size);
    let deletes = fields.check(Shared("file_log_delete_old"), "Delete backup logs older than:");
    let age = fields.number(Shared("file_log_age"), Numbers::new(1, 365));
    let unit = fields.choice(Shared("file_log_age_type"), &[("days", 0), ("months", 1), ("years", 2)]);
    follow(&deletes, &age);
    follow(&deletes, &unit);
    append(
        &files,
        &[
            &table(&[("Save path:", &path.widget)]),
            &row(&[backup.upcast_ref(), with_unit(&size, "KiB").upcast_ref()]),
            &row(&[deletes.upcast_ref(), age.upcast_ref(), unit.upcast_ref()]),
        ],
    );
    fields.group(Shared("file_log_enabled"), "Log Files", &files).0
}

fn rates(fields: &Fields, upload: &'static str, download: &'static str) -> Grid {
    let rate = |name| {
        let field = fields.number(Shared(name), RATES);
        name_least(&field, "∞");
        with_unit(&field, "KiB/s")
    };
    table(&[("Upload:", &rate(upload)), ("Download:", &rate(download))])
}

/// Two numbers for a time of day, which the settings only take together.
fn time(fields: &Fields, hour: &'static str, minute: &'static str) -> (gtk4::Box, [SpinButton; 2]) {
    let parts = [(hour, 23), (minute, 59)].map(|(name, most)| {
        let field = spin_button(Numbers::new(0, most), 1.0, 0);
        field.set_value(fields.load(Shared(name)).as_i64().unwrap_or(0) as f64);
        let changed = fields.changed();
        field.connect_value_changed(move |_| changed());
        field
    });
    let [hours, minutes] = parts.clone();
    fields.add(move || {
        vec![(Shared(hour), hours.value_as_int().into()), (Shared(minute), minutes.value_as_int().into())]
    });
    (row(&[parts[0].upcast_ref(), label(":").upcast_ref(), parts[1].upcast_ref()]), parts)
}

/// The start and the end of the schedule, which must not be the same.
pub struct Schedule {
    times: [[SpinButton; 2]; 2],
}

impl Schedule {
    /// Upstream refuses this even while the schedule is off.
    pub fn is_empty(&self) -> bool {
        let [from, to] = self.times.each_ref().map(|time| time.each_ref().map(SpinButton::value_as_int));
        from == to
    }
}

pub fn speed(fields: &Fields) -> (gtk4::Box, Schedule) {
    let page = column();
    page.append(&framed("Global Rate Limits", &rates(fields, "up_limit", "dl_limit")));

    let alternative = column();
    alternative.append(&rates(fields, "alt_up_limit", "alt_dl_limit"));
    let (from, start) = time(fields, "schedule_from_hour", "schedule_from_min");
    let (to, end) = time(fields, "schedule_to_hour", "schedule_to_min");
    let days: [(&str, i32); 10] = [
        ("Every day", 0),
        ("Weekdays", 1),
        ("Weekends", 2),
        ("Monday", 3),
        ("Tuesday", 4),
        ("Wednesday", 5),
        ("Thursday", 6),
        ("Friday", 7),
        ("Saturday", 8),
        ("Sunday", 9),
    ];
    let day: DropDown = fields.choice(Shared("scheduler_days"), &days);
    let times = table(&[("From:", &from), ("To:", &to), ("When:", &day)]);
    let title = "Schedule the use of alternative rate limits";
    let (schedule, _) = fields.group(Shared("scheduler_enabled"), title, &times);
    alternative.append(&schedule);
    page.append(&framed("Alternative Rate Limits", &alternative));

    let settings = column();
    for (name, title) in [
        ("limit_utp_rate", "Apply rate limit to µTP protocol"),
        ("limit_tcp_overhead", "Apply rate limit to transport overhead"),
        ("limit_lan_peers", "Apply rate limit to peers on LAN"),
    ] {
        settings.append(&fields.check(Shared(name), title));
    }
    page.append(&framed("Rate Limits Settings", &settings));
    (page, Schedule { times: [start, end] })
}

pub fn search(fields: &Fields) -> gtk4::Box {
    let page = column();
    let results = fields.check(Shared("store_search_job_results"), "Also store search results");
    let (tabs, _) = fields.group(Shared("store_search_jobs"), "Store opened tabs", &results);
    let length = fields.number(Number("Search/HistoryLength", 50), Numbers::new(0, 99));
    let closes =
        fields.check(Flag("Search/CloseSearchTabWithMiddleClick", true), "Allow closing tabs with middle-click");
    let content = column();
    append(&content, &[&tabs, &table(&[("History length", &length)]), &closes]);
    page.append(&framed("Search UI", &content));
    page
}

/// The button opens the rules of the downloader.
pub fn rss(fields: &Fields) -> gtk4::Box {
    const MOST: i32 = i32::MAX - 1;
    let page = column();
    let reader = column();
    let interval = fields.number(Shared("rss_refresh_interval"), Numbers::new(1, 999_999));
    let delay = fields.number(Shared("rss_fetch_delay"), Numbers::new(0, MOST));
    let most = fields.number(Shared("rss_max_articles_per_feed"), Numbers::new(0, MOST));
    append(
        &reader,
        &[
            &fields.check(Shared("rss_processing_enabled"), "Enable fetching RSS feeds"),
            &table(&[
                ("Feeds refresh interval:", &with_unit(&interval, "min")),
                ("Same host request delay:", &with_unit(&delay, "sec")),
                ("Maximum number of articles per feed:", &most),
            ]),
        ],
    );
    page.append(&framed("RSS Reader", &reader));

    let downloader = column();
    let edit = gtk4::Button::builder()
        .label("Edit auto downloading rules...")
        .action_name("options.rss-rules")
        .halign(gtk4::Align::Start)
        .build();
    let enabled = fields.check(Shared("rss_auto_downloading_enabled"), "Enable auto downloading of RSS torrents");
    append(&downloader, &[&enabled, &edit]);
    page.append(&framed("RSS Torrent Auto Downloader", &downloader));

    let episodes = column();
    append(
        &episodes,
        &[
            &fields.check(Shared("rss_download_repack_proper_episodes"), "Download REPACK/PROPER episodes"),
            &label("Filters:"),
            &fields.lines(Shared("rss_smart_episode_filters")).0,
        ],
    );
    page.append(&framed("RSS Smart Episode Filter", &episodes));
    page
}

#[cfg(test)]
mod tests {
    use super::language;

    #[test]
    fn a_locale_finds_its_language() {
        for (locale, expected) in [
            ("de", "de"),
            ("de_DE", "de"),
            ("en_GB", "en_GB"),
            ("en_US", "en"),
            ("C", "en"),
            ("xx_YY", "en"),
            ("eo_XX", "eo"),
            ("ltg_LV", "ltg"),
            ("uz", "uz@Latn"),
            ("uz_UZ", "uz@Latn"),
            ("az_AZ", "az@latin"),
            ("sr@latin", "sr@latin"),
            ("sr_RS@latin", "sr@latin"),
            ("sr_RS", "sr"),
            ("", "en"),
        ] {
            assert_eq!(language(locale), expected, "{locale:?}");
        }
    }
}
