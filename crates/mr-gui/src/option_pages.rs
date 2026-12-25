//! The pages of the options. Ported from upstream's `optionsdialog.cpp` and `optionsdialog.ui`.

use std::borrow::Cow;

use gtk4::glib::markup_escape_text;
use gtk4::prelude::*;
use gtk4::{Button, DropDown, Grid, Label, Orientation, SpinButton};
use mr_webapi::LANGUAGES;

use crate::add_dialog::{framed, row};
use crate::appearance::{THEME, USES_THEME};
use crate::article_html::{Piece, read};
use crate::number_field::name_least;
use crate::option_fields::{Fields, Numbers, Place, follow, spin_button};
use crate::path_field::PathField;
use crate::texts::{Phrase, phrase, tr, tr_as};

use Place::{Flag, Not, Number, Shared, Text};

/// In upstream's order, which is not that of the numbers in the settings.
const DOUBLE_CLICKS: [(Phrase, i32); 5] = [
    (phrase("OptionsDialog", "Start / stop torrent", ""), 0),
    (phrase("OptionsDialog", "Open destination folder", ""), 1),
    (phrase("OptionsDialog", "Preview file, otherwise open destination folder", ""), 2),
    (phrase("OptionsDialog", "Open torrent options dialog", ""), 4),
    (phrase("OptionsDialog", "No action", ""), 3),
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

/// The units of upstream start with a space, because Qt shows them in the field.
pub fn with_unit(field: &SpinButton, unit: &str) -> gtk4::Box {
    row(&[field.upcast_ref(), label(unit.trim()).upcast_ref()])
}

/// Turns one paragraph of HTML into markup of Pango, which knows fewer tags and entities, and shows nothing at all if
/// a translator left a tag open.
pub fn markup(html: &str) -> String {
    let pieces = read(&format!("<p>{html}</p>"), "").into_iter();
    let texts = pieces.map(|piece| {
        let Piece::Text(text, style) = piece else { return String::new() };
        let text = markup_escape_text(&text);
        let text = if style.is_italic { format!("<i>{text}</i>") } else { text.into() };
        if style.is_bold { format!("<b>{text}</b>") } else { text }
    });
    texts.collect()
}

/// `html` is a text of upstream with one link, or without any tag. Its address is not used, because the program has
/// put its own name there.
pub fn link(html: &str, address: &str) -> Label {
    let (before, rest) = html.split_once('<').unwrap_or(("", html));
    let rest = rest.split_once('>').map_or(rest, |(_, rest)| rest);
    let (text, after) = rest.split_once("</a>").unwrap_or((rest, ""));
    let [before, text, after] = [before, text, after].map(markup_escape_text);
    let markup = format!("{before}<a href=\"{address}\">{text}</a>{after}");
    Label::builder().label(markup).use_markup(true).xalign(0.0).build()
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
    let schemes = [
        (tr_as("OptionsDialog", "Dark", "Dark color scheme"), "Dark"),
        (tr_as("OptionsDialog", "Light", "Light color scheme"), "Light"),
        (tr_as("OptionsDialog", "System", "System color scheme"), "System"),
    ];
    let scheme = fields.choice(Text("Appearance/ColorScheme", "System"), &schemes);
    let system_icons = fields.check(
        Flag("Preferences/Advanced/useSystemIconTheme", false),
        &tr("OptionsDialog", "Use icons from system theme"),
    );
    let restart = label(&tr("OptionsDialog", "Changing Interface settings requires application restart"));
    // The program has no bundles of themes.
    let kind = tr("OptionsDialog", "qBittorrent UI Theme file (*.qbtheme config.json)").replace("*.qbtheme ", "");
    let kinds = &[(kind.as_str(), &["config.json"] as &[_])];
    let file = fields
        .path(Text(THEME, ""), PathField::for_file(&tr("OptionsDialog", "Select qBittorrent UI Theme file"), kinds));
    let theme = table(&[(&tr("OptionsDialog", "UI Theme file:"), &file.widget)]);
    let (theme, uses_theme) =
        fields.group(Flag(USES_THEME, false), &tr("OptionsDialog", "Use custom UI Theme"), &theme);
    let customize = Button::builder()
        .label(tr("OptionsDialog", "Customize UI Theme..."))
        .action_name("options.customize-theme")
        .build();
    // The action decides whether the button itself can be used.
    let customize = row(&[customize.upcast_ref()]);
    uses_theme.bind_property("active", &customize, "sensitive").sync_create().invert_boolean().build();
    append(
        &interface,
        &[
            &restart,
            &table(&[(&tr("OptionsDialog", "Language:"), &locale), (&tr("OptionsDialog", "Color scheme:"), &scheme)]),
        ],
    );
    append(&interface, &[&theme, &system_icons, &customize]);
    page.append(&framed(&tr("OptionsDialog", "Interface"), &interface));

    let list = column();
    let confirms =
        fields.check(Shared("confirm_torrent_deletion"), &tr("OptionsDialog", "Confirm when deleting torrents"));
    confirms.set_tooltip_text(Some(&tr("OptionsDialog", "Shows a confirmation dialog upon torrent deletion")));
    let stripes = fields.check(
        Flag("Preferences/General/AlternatingRowColors", true),
        &tr("OptionsDialog", "Use alternating row colors"),
    );
    let colors = fields.check(
        Flag("GUI/TransferList/UseTorrentStatesColors", true),
        &tr("OptionsDialog", "Use different text colors by torrent states"),
    );
    let bars = fields.check(
        Flag("GUI/TransferList/ProgressBarFollowsTextColor", false),
        &tr("OptionsDialog", "Make progress bars follow text colors"),
    );
    follow(&colors, &bars);
    let hides = fields.check(
        Flag("Preferences/General/HideZeroValues", false),
        &tr("OptionsDialog", "Hide zero and infinity values"),
    );
    let when = fields.choice(
        Number("Preferences/General/HideZeroComboValues", 0),
        &[(&tr("OptionsDialog", "Always"), 0), (&tr("OptionsDialog", "Stopped torrents only"), 1)],
    );
    follow(&hides, &when);
    let action = |key, default: i32| {
        let place = Number(key, default);
        let saved = fields.load(place);
        let is_known = DOUBLE_CLICKS.iter().any(|(_, action)| saved == *action);
        let choices = DOUBLE_CLICKS.map(|(title, action)| (title.tr(), action));
        fields.choice_from(place, &choices, if is_known { saved } else { default.into() })
    };
    let clicks = table(&[
        (&tr("OptionsDialog", "Downloading torrents:"), &action("Preferences/Downloads/DblClOnTorDl", 0)),
        (&tr("OptionsDialog", "Completed torrents:"), &action("Preferences/Downloads/DblClOnTorFn", 1)),
    ]);
    let empty = fields.check(
        Flag("TransferListFilters/HideZeroStatusFilters", false),
        &tr("OptionsDialog", "Auto hide zero status filters"),
    );
    let separate = fields.check(
        Flag("TransferListFilters/SeparateTrackerStatusFilter", false),
        &tr("OptionsDialog", "Use separate \"Tracker status\" filter"),
    );
    separate.set_tooltip_text(Some(&tr(
        "OptionsDialog",
        "Use separate \"Tracker status\" filter. Otherwise it gets merged with \"Trackers\" filter.",
    )));
    let zeros = row(&[hides.upcast_ref(), when.upcast_ref()]);
    append(&list, &[&confirms, &stripes, &colors, &bars, &zeros]);
    append(&list, &[&framed(&tr("OptionsDialog", "Action on double-click"), &clicks), &empty, &separate]);
    page.append(&framed(&tr("OptionsDialog", "Transfer List"), &list));

    let drag = fields.check(
        Flag("Preferences/General/TorrentContentDragEnabled", false),
        &tr("OptionsDialog", "Drag content from qBittorrent"),
    );
    drag.set_tooltip_text(Some(&tr("OptionsDialog", "Replaces multi-selection (hold Alt key to invert)")));
    page.append(&framed(&tr("OptionsDialog", "Torrent Content View"), &drag));

    let status = column();
    let space = fields.check(
        Flag("Preferences/General/StatusbarFreeDiskSpaceDisplayed", false),
        &tr("OptionsDialog", "Show free disk space"),
    );
    append(
        &status,
        &[&space, &fields.check(Shared("status_bar_external_ip"), &tr("OptionsDialog", "Show external IP"))],
    );
    page.append(&framed(&tr("OptionsDialog", "Status Bar"), &status));
    page.append(&framed(&tr("OptionsDialog", "Desktop"), &desktop(fields)));

    let power = column();
    for (key, title) in [
        (
            "Preferences/General/PreventFromSuspendWhenDownloading",
            &tr("OptionsDialog", "Inhibit system sleep when torrents are downloading"),
        ),
        (
            "Preferences/General/PreventFromSuspendWhenSeeding",
            &tr("OptionsDialog", "Inhibit system sleep when torrents are seeding"),
        ),
    ] {
        power.append(&fields.check(Flag(key, false), title));
    }
    page.append(&framed(&tr("OptionsDialog", "Power Management"), &power));
    page.append(&log_files(fields));
    page.append(&fields.check(Shared("performance_warning"), &tr("OptionsDialog", "Log performance warnings")));
    page
}

fn desktop(fields: &Fields) -> gtk4::Box {
    let desktop = column();
    let splash = fields
        .check(Not("Preferences/General/NoSplashScreen", true), &tr("OptionsDialog", "Show splash screen on start up"));
    let states = [
        (&tr("OptionsDialog", "Normal"), "Normal"),
        (&tr("OptionsDialog", "Minimized"), "Minimized"),
        (&tr("OptionsDialog", "Hidden"), "Hidden"),
    ];
    let state = fields.choice(Text("GUI/StartUpWindowState", "Normal"), &states);
    let exit = fields.check(
        Flag("Preferences/General/ExitConfirm", true),
        &tr("OptionsDialog", "Confirmation on exit when torrents are active"),
    );
    exit.set_tooltip_text(Some(&tr("OptionsDialog", "Shows a confirmation dialog when exiting with active torrents")));
    let auto_exit = fields.check(
        Not("ShutdownConfirmDlg/DontConfirmAutoExit", false),
        &tr("OptionsDialog", "Confirmation on auto-exit when downloads finish"),
    );
    let tray = column();
    let minimize = fields.check(
        Flag("Preferences/General/MinimizeToTray", false),
        &tr("OptionsDialog", "Minimize qBittorrent to notification area"),
    );
    minimize.set_tooltip_text(Some(&tr(
        "OptionsDialog",
        "When minimizing, the main window is closed and must be reopened from the systray icon",
    )));
    let close = fields.check(
        Flag("Preferences/General/CloseToTray", true),
        &tr("OptionsDialog", "Close qBittorrent to notification area"),
    );
    close.set_tooltip_text(Some(&tr(
        "OptionsDialog",
        "The systray icon will still be visible when closing the main window",
    )));
    let styles = [(&tr("OptionsDialog", "Normal"), "Normal"), (&tr("OptionsDialog", "Monochrome"), "Monochrome")];
    let style = fields.choice(Text("Appearance/TrayIconStyle", "Normal"), &styles);
    append(&tray, &[&minimize, &close, &table(&[(&tr("OptionsDialog", "Tray icon style:"), &style)])]);
    let shows_tray = Flag("Preferences/General/SystrayEnabled", true);
    let (tray, _) =
        fields.group_with_key(shows_tray, &tr("OptionsDialog", "Show &qBittorrent in notification area"), &tray);
    append(
        &desktop,
        &[&splash, &table(&[(&tr("OptionsDialog", "Window state on start up:"), &state)]), &exit, &auto_exit, &tray],
    );
    desktop
}

fn log_files(fields: &Fields) -> gtk4::Frame {
    let files = column();
    let path = fields.path(Shared("file_log_path"), PathField::new(&tr("OptionsDialog", "Choose a save directory")));
    let backup = fields.check(Shared("file_log_backup_enabled"), &tr("OptionsDialog", "Backup the log file after:"));
    backup.set_tooltip_text(Some(&tr(
        "OptionsDialog",
        "Creates an additional log file after the log file reaches the specified file size",
    )));
    let size = fields.number(Shared("file_log_max_size"), Numbers::new(1, 1_024_000));
    follow(&backup, &size);
    let deletes = fields.check(Shared("file_log_delete_old"), &tr("OptionsDialog", "Delete backup logs older than:"));
    let age = fields.number(Shared("file_log_age"), Numbers::new(1, 365));
    let unit = fields.choice(
        Shared("file_log_age_type"),
        &[(&tr("OptionsDialog", "days"), 0), (&tr("OptionsDialog", "months"), 1), (&tr("OptionsDialog", "years"), 2)],
    );
    follow(&deletes, &age);
    follow(&deletes, &unit);
    append(
        &files,
        &[
            &table(&[(&tr("OptionsDialog", "Save path:"), &path.widget)]),
            &row(&[backup.upcast_ref(), with_unit(&size, &tr("OptionsDialog", " KiB")).upcast_ref()]),
            &row(&[deletes.upcast_ref(), age.upcast_ref(), unit.upcast_ref()]),
        ],
    );
    fields.group_with_key(Shared("file_log_enabled"), &tr("OptionsDialog", "&Log Files"), &files).0
}

fn rates(fields: &Fields, upload: &'static str, download: &'static str) -> Grid {
    let rate = |name| {
        let field = fields.number(Shared(name), RATES);
        name_least(&field, &tr("OptionsDialog", "∞"));
        with_unit(&field, &tr("OptionsDialog", " KiB/s"))
    };
    table(&[(&tr("OptionsDialog", "Upload:"), &rate(upload)), (&tr("OptionsDialog", "Download:"), &rate(download))])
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
    page.append(&framed(&tr("OptionsDialog", "Global Rate Limits"), &rates(fields, "up_limit", "dl_limit")));

    let alternative = column();
    alternative.append(&rates(fields, "alt_up_limit", "alt_dl_limit"));
    let (from, start) = time(fields, "schedule_from_hour", "schedule_from_min");
    let (to, end) = time(fields, "schedule_to_hour", "schedule_to_min");
    // Upstream has the names of the days from Qt. These are the ones of its WebUI.
    let days: [(Cow<str>, i32); 10] = [
        (tr("OptionsDialog", "Every day"), 0),
        (tr("OptionsDialog", "Weekdays"), 1),
        (tr("OptionsDialog", "Weekends"), 2),
        (tr_as("HttpServer", "Monday", "Schedule the use of alternative rate limits on ..."), 3),
        (tr_as("HttpServer", "Tuesday", "Schedule the use of alternative rate limits on ..."), 4),
        (tr_as("HttpServer", "Wednesday", "Schedule the use of alternative rate limits on ..."), 5),
        (tr_as("HttpServer", "Thursday", "Schedule the use of alternative rate limits on ..."), 6),
        (tr_as("HttpServer", "Friday", "Schedule the use of alternative rate limits on ..."), 7),
        (tr_as("HttpServer", "Saturday", "Schedule the use of alternative rate limits on ..."), 8),
        (tr_as("HttpServer", "Sunday", "Schedule the use of alternative rate limits on ..."), 9),
    ];
    let day: DropDown = fields.choice(Shared("scheduler_days"), &days);
    let times = table(&[
        (&tr_as("OptionsDialog", "From:", "From start time"), &from),
        (&tr_as("OptionsDialog", "To:", "To end time"), &to),
        (&tr("OptionsDialog", "When:"), &day),
    ]);
    let title = tr("OptionsDialog", "Schedule &the use of alternative rate limits");
    let (schedule, _) = fields.group_with_key(Shared("scheduler_enabled"), &title, &times);
    alternative.append(&schedule);
    page.append(&framed(&tr("OptionsDialog", "Alternative Rate Limits"), &alternative));

    let settings = column();
    for (name, title) in [
        ("limit_utp_rate", &tr("OptionsDialog", "Apply rate limit to µTP protocol")),
        ("limit_tcp_overhead", &tr("OptionsDialog", "Apply rate limit to transport overhead")),
        ("limit_lan_peers", &tr("OptionsDialog", "Apply rate limit to peers on LAN")),
    ] {
        settings.append(&fields.check(Shared(name), title));
    }
    page.append(&framed(&tr("OptionsDialog", "Rate Limits Settings"), &settings));
    (page, Schedule { times: [start, end] })
}

pub fn search(fields: &Fields) -> gtk4::Box {
    let page = column();
    let results = fields.check(Shared("store_search_job_results"), &tr("OptionsDialog", "Also store search results"));
    let (tabs, _) = fields.group(Shared("store_search_jobs"), &tr("OptionsDialog", "Store opened tabs"), &results);
    let length = fields.number(Number("Search/HistoryLength", 50), Numbers::new(0, 99));
    let closes = fields.check(
        Flag("Search/CloseSearchTabWithMiddleClick", true),
        &tr("OptionsDialog", "Allow closing tabs with middle-click"),
    );
    let content = column();
    append(&content, &[&tabs, &table(&[(&tr("OptionsDialog", "History length"), &length)]), &closes]);
    page.append(&framed(&tr("OptionsDialog", "Search UI"), &content));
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
            &fields.check(Shared("rss_processing_enabled"), &tr("OptionsDialog", "Enable fetching RSS feeds")),
            &table(&[
                (&tr("OptionsDialog", "Feeds refresh interval:"), &with_unit(&interval, &tr("OptionsDialog", " min"))),
                (&tr("OptionsDialog", "Same host request delay:"), &with_unit(&delay, &tr("OptionsDialog", " sec"))),
                (&tr("OptionsDialog", "Maximum number of articles per feed:"), &most),
            ]),
        ],
    );
    page.append(&framed(&tr("OptionsDialog", "RSS Reader"), &reader));

    let downloader = column();
    let edit = gtk4::Button::builder()
        .label(tr("OptionsDialog", "Edit auto downloading rules..."))
        .action_name("options.rss-rules")
        .halign(gtk4::Align::Start)
        .build();
    let enabled = fields
        .check(Shared("rss_auto_downloading_enabled"), &tr("OptionsDialog", "Enable auto downloading of RSS torrents"));
    append(&downloader, &[&enabled, &edit]);
    page.append(&framed(&tr("OptionsDialog", "RSS Torrent Auto Downloader"), &downloader));

    let episodes = column();
    append(
        &episodes,
        &[
            &fields.check(
                Shared("rss_download_repack_proper_episodes"),
                &tr("OptionsDialog", "Download REPACK/PROPER episodes"),
            ),
            &label(&tr("OptionsDialog", "Filters:")),
            &fields.lines(Shared("rss_smart_episode_filters")).0,
        ],
    );
    page.append(&framed(&tr("OptionsDialog", "RSS Smart Episode Filter"), &episodes));
    page
}

#[cfg(test)]
mod tests {
    use super::{language, markup};

    #[test]
    fn damaged_tags_of_translators_do_no_harm() {
        assert_eq!(markup("a <strong>b</strong> &ldquo;c&rdquo; & d"), "a <b>b</b> \u{201c}c\u{201d} &amp; d");
        assert_eq!(markup("a <strong>b<strong> <em>c"), "a <b>b </b><b><i>c</i></b>");
    }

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
