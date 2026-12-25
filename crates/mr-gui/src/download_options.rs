//! The options for downloads. Ported from upstream's `optionsdialog.cpp` and `optionsdialog.ui`.

use std::borrow::Cow;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{Align, Button, CheckButton, Label};

use crate::add_dialog::{ENABLED, check, framed, row};
use crate::option_fields::{Fields, Place, follow};
use crate::option_pages::{append, column, label, markup, table};
use crate::path_field::PathField;
use crate::texts::{fill, tr, tr_as};
use crate::watched_list::WatchedList;

use Place::{Flag, Not, Shared};

const MERGES: Place = Flag("GUI/ConfirmActions/MergeTrackers", true);
/// The names in the settings with the usual ports.
const ENCRYPTIONS: [(&str, u16); 3] = [("None", 25), ("STARTTLS", 587), ("SMTPS", 465)];

fn excluded_names() -> Cow<'static, str> {
    tr(
        "OptionsDialog",
        "Blacklist filtered file names from being downloaded from torrent(s).\n\
        Files matching any of the filters in this list will have their priority automatically set to \"Do not \
        download\".\n\n\
        Use newlines to separate multiple entries. Can use wildcards as outlined below.\n\
        *: matches zero or more of any characters.\n\
        ?: matches any single character.\n\
        [...]: sets of characters can be represented in square brackets.\n\n\
        Examples\n\
        *.exe: filter '.exe' file extension.\n\
        readme.txt: filter exact file name.\n\
        ?.txt: filter 'a.txt', 'b.txt' but not 'aa.txt'.\n\
        readme[0-9].txt: filter 'readme1.txt', 'readme2.txt' but not 'readme10.txt'.",
    )
}

fn about_recipients() -> String {
    let separate = [
        tr("OptionsDialog", "Separate multiple emails with a semicolon."),
        tr("OptionsDialog", "Separate multiple email addresses within each email with a comma."),
    ];
    let example = [
        tr("OptionsDialog", "Example:"),
        tr(
            "OptionsDialog",
            "a@x.com;b@y.com,c@z.com - send two emails: the first to just a@x.com, the second to both b@y.com and \
            c@z.com",
        ),
    ];
    let note = tr(
        "OptionsDialog",
        "Note: b@y.com & c@z.com will both see each other's email addresses, whereas a@x.com will not see them nor be \
        seen.",
    );
    let provide = tr("OptionsDialog", "Provide the recipient email address or addresses.");
    [&*provide, &separate.join("\n"), &example.join("\n"), &note].join("\n\n")
}

fn about_server() -> String {
    let address = [
        tr(
            "OptionsDialog",
            "The server address can be entered either as a DNS name or an IP address (DNS name recommended).",
        ),
        tr("OptionsDialog", "To manually specify the server port, add a colon and then the port number to the end."),
    ];
    let example = [
        tr("OptionsDialog", "Example:"),
        tr("OptionsDialog", "smtp.example.com:465 - connect to server smtp.example.com on port 465"),
    ];
    let provide = tr("OptionsDialog", "Provide the SMTP server address for sending email notifications.");
    [&*provide, &address.join("\n"), &example.join("\n")].join("\n\n")
}

/// What can stand in the command of a program.
fn parameters() -> String {
    let parameters = [
        tr("OptionsDialog", "Supported parameters (case sensitive):"),
        tr("OptionsDialog", "%N: Torrent name"),
        tr("OptionsDialog", "%L: Category"),
        tr("OptionsDialog", "%G: Tags (separated by comma)"),
        tr("OptionsDialog", "%F: Content path (same as root path for multifile torrent)"),
        tr("OptionsDialog", "%R: Root path (first torrent subdirectory path)"),
        tr("OptionsDialog", "%D: Save path"),
        tr("OptionsDialog", "%C: Number of files"),
        tr("OptionsDialog", "%Z: Torrent size (bytes)"),
        tr("OptionsDialog", "%T: Current tracker"),
        tr("OptionsDialog", "%I: Info hash v1 (or '-' if unavailable)"),
        tr("OptionsDialog", "%J: Info hash v2 (or '-' if unavailable)"),
        tr(
            "OptionsDialog",
            "%K: Torrent ID (either sha-1 info hash for v1 torrent or truncated sha-256 info hash for v2/hybrid \
            torrent)",
        ),
        tr("OptionsDialog", "%M: Comment"),
    ];
    let tip = tr(
        "OptionsDialog",
        "Tip: Encapsulate parameter with quotation marks to avoid text being cut off at whitespace (e.g., \"%N\")",
    );
    format!("{}\n{tip}", parameters.join("\n    "))
}

/// Upstream builds this and the next one from HTML and texts too.
fn about_conditions() -> String {
    let parts = [
        format!("<b>{}</b> - {}", tr("OptionsDialog", "None"), tr("OptionsDialog", "No stop condition is set.")),
        format!(
            "<b>{}</b> - {} <em>{}</em>",
            tr("OptionsDialog", "Metadata received"),
            tr("OptionsDialog", "Torrent will stop after metadata is received."),
            tr("OptionsDialog", "Torrents that have metadata initially will be added as stopped."),
        ),
        format!(
            "<b>{}</b> - {} <em>{}</em>",
            tr("OptionsDialog", "Files checked"),
            tr("OptionsDialog", "Torrent will stop after files are initially checked."),
            tr("OptionsDialog", "This will also download metadata if it wasn't there initially."),
        ),
    ];
    parts.map(|part| markup(&part)).join("\n\n")
}

fn about_encryptions() -> String {
    let texts = [
        (
            tr("OptionsDialog", "None"),
            tr("OptionsDialog", "no encryption used when sending emails"),
            tr("OptionsDialog", "(last choice if no other option)"),
        ),
        (
            tr("OptionsDialog", "STARTTLS"),
            tr("OptionsDialog", "use STARTTLS encryption when sending emails"),
            tr("OptionsDialog", "(alternative choice if supported)"),
        ),
        (
            tr("OptionsDialog", "SMTPS"),
            tr("OptionsDialog", "use SMTPS encryption when sending emails"),
            tr("OptionsDialog", "(best choice if supported)"),
        ),
    ];
    let mut parts = vec![markup(&tr("OptionsDialog", "Select the encryption type used when sending SMTP emails"))];
    let default = tr("OptionsDialog", "Default port");
    parts.extend(texts.iter().zip(ENCRYPTIONS).map(|((name, use_of, advice), (_, port))| {
        markup(&format!("<b>{name}</b>: {use_of}<br><b>{advice}</b> <em>[{default}] : [{port}]</em>"))
    }));
    parts.join("\n\n")
}

fn about_deletion() -> String {
    let parts = [
        tr(
            "OptionsDialog",
            "By enabling these options, you can <strong>irrevocably lose</strong> your .torrent files!",
        ),
        tr(
            "OptionsDialog",
            "When these options are enabled, qBittorrent will <strong>delete</strong> .torrent files after they were \
            successfully (the first option) or not (the second option) added to its download queue. This will be \
            applied <strong>not only</strong> to the files opened via &ldquo;Add torrent&rdquo; menu action but to \
            those opened via <strong>file type association</strong> as well",
        ),
        tr(
            "OptionsDialog",
            "If you enable the second option (&ldquo;Also when addition is cancelled&rdquo;) the .torrent file \
            <strong>will be deleted</strong> even if you press &ldquo;<strong>Cancel</strong>&rdquo; in the \
            &ldquo;Add torrent&rdquo; dialog",
        ),
    ];
    parts.map(|part| markup(&part)).join("\n\n")
}

pub fn downloads(fields: &Fields, watched: &WatchedList) -> gtk4::Box {
    let page = column();
    page.append(&framed(&tr("OptionsDialog", "When adding a torrent"), &adding(fields)));

    let preallocate =
        fields.check(Shared("preallocate_all"), &tr("OptionsDialog", "Pre-allocate disk space for all files"));
    preallocate.set_tooltip_text(Some(&tr(
        "OptionsDialog",
        "Allocate full file sizes on disk before starting downloads, to minimize fragmentation. Only \
        useful for HDDs.",
    )));
    let recursive = fields.check(
        Not("Preferences/Advanced/DisableRecursiveDownload", false),
        &tr("OptionsDialog", "Enable recursive download dialog"),
    );
    recursive.set_tooltip_text(Some(&tr(
        "OptionsDialog",
        "When a torrent is downloaded, offer to add torrents from any .torrent files found inside it",
    )));
    append(
        &page,
        &[
            &preallocate,
            &fields.check(
                Shared("incomplete_files_ext"),
                &tr("OptionsDialog", "Append .!qB extension to incomplete files"),
            ),
            &fields.check(
                Shared("use_unwanted_folder"),
                &tr("OptionsDialog", "Keep unselected files in \".unwanted\" folder"),
            ),
            &recursive,
        ],
    );
    page.append(&framed(&tr("OptionsDialog", "Saving Management"), &saving(fields)));
    page.append(&framed(&tr("OptionsDialog", "Automatically add torrents from:"), &watched.widget));

    let (names, view) = fields.lines(Shared("excluded_file_names"));
    view.set_tooltip_text(Some(&excluded_names()));
    page.append(
        &fields.group(Shared("excluded_file_names_enabled"), &tr("OptionsDialog", "Excluded file names"), &names).0,
    );
    page.append(&mail(fields));

    let programs = column();
    for (switch, name, title) in [
        (
            "autorun_on_torrent_added_enabled",
            "autorun_on_torrent_added_program",
            &tr("OptionsDialog", "Run on torrent added:"),
        ),
        ("autorun_enabled", "autorun_program", &tr("OptionsDialog", "Run on torrent finished:")),
    ] {
        programs.append(&fields.group(Shared(switch), title, &fields.trimmed(Shared(name))).0);
    }
    let parameters = label(&parameters());
    parameters.set_wrap(true);
    parameters.set_selectable(true);
    programs.append(&parameters);
    page.append(&framed(&tr("OptionsDialog", "Run external program"), &programs));
    page
}

fn adding(fields: &Fields) -> gtk4::Box {
    let adding = column();
    let front = fields
        .check(Flag("AddNewTorrentDialog/TopLevel", true), &tr("OptionsDialog", "Bring torrent dialog to the front"));
    let (dialog, shows_dialog) = fields.group_with_key(
        Flag(ENABLED, true),
        &tr("OptionsDialog", "Display &torrent content and some options"),
        &front,
    );
    let layouts = [
        (&tr("OptionsDialog", "Original"), "Original"),
        (&tr("OptionsDialog", "Create subfolder"), "Subfolder"),
        (&tr("OptionsDialog", "Don't create subfolder"), "NoSubfolder"),
    ];
    let layout = fields.choice(Shared("torrent_content_layout"), &layouts);
    let to_top = fields.check(Shared("add_to_top_of_queue"), &tr("OptionsDialog", "Add to top of queue"));
    to_top.set_tooltip_text(Some(&tr("OptionsDialog", "The torrent will be added to the top of the download queue")));
    let stopped =
        fields.check(Shared("add_stopped_enabled"), &tr("OptionsDialog", "Do not start the download automatically"));
    stopped
        .set_tooltip_text(Some(&tr("OptionsDialog", "The torrent will be added to download list in a stopped state")));
    let conditions = [
        (&tr("OptionsDialog", "None"), "None"),
        (&tr("OptionsDialog", "Metadata received"), "MetadataReceived"),
        (&tr("OptionsDialog", "Files checked"), "FilesChecked"),
    ];
    let condition = fields.choice(Shared("torrent_stop_condition"), &conditions);
    condition.set_tooltip_markup(Some(&about_conditions()));
    let condition = table(&[(&tr("OptionsDialog", "Torrent stop condition:"), &condition)]);
    stopped.bind_property("active", &condition, "sensitive").sync_create().invert_boolean().build();
    append(
        &adding,
        &[
            &dialog,
            &table(&[(&tr("OptionsDialog", "Torrent content layout:"), &layout)]),
            &to_top,
            &stopped,
            &condition,
        ],
    );

    let duplicates = column();
    duplicates
        .append(&fields.check(Shared("merge_trackers"), &tr("OptionsDialog", "Merge trackers to existing torrent")));
    duplicates.append(&merge_question(fields, &shows_dialog));
    adding.append(&framed(&tr("OptionsDialog", "When adding a duplicate torrent"), &duplicates));

    let backup = column();
    for (switch, name, title) in [
        ("torrent_files_backup_enabled", "torrent_files_backup_dir", &tr("OptionsDialog", "Store backup in:")),
        (
            "torrent_files_finished_backup_dir_enabled",
            "torrent_files_finished_backup_dir",
            &tr("OptionsDialog", "When torrent finished move backup to:"),
        ),
    ] {
        let switch = fields.check(Shared(switch), title);
        let folder = fields.path(Shared(name), PathField::new(&tr("OptionsDialog", "Choose backup directory")));
        follow(&switch, &folder.widget);
        append(&backup, &[&switch, &folder.widget]);
    }
    backup.append(
        &fields
            .check(Shared("remove_torrent_file_backup"), &tr("OptionsDialog", "Remove backup when removing torrent")),
    );
    adding.append(&framed(&tr("OptionsDialog", "Store backup .torrent file"), &backup));
    adding.append(&deletion(fields));
    adding
}

/// The question can only come up with the dialog. Without that it is shown as off, and the setting stays.
fn merge_question(fields: &Fields, shows_dialog: &CheckButton) -> CheckButton {
    let saved = fields.flag(MERGES);
    let question = check(
        &tr("OptionsDialog", "Ask to merge trackers for manually added torrent"),
        saved && shows_dialog.is_active(),
    );
    follow(shows_dialog, &question);
    let shown = question.clone();
    shows_dialog.connect_toggled(move |switch| shown.set_active(saved && switch.is_active()));
    let changed = fields.changed();
    question.connect_toggled(move |_| changed());
    let (read, dialog) = (question.clone(), shows_dialog.clone());
    fields.add(move || if dialog.is_active() { vec![(MERGES, read.is_active().into())] } else { Vec::new() });
    question
}

/// Two switches for one setting.
fn deletion(fields: &Fields) -> gtk4::Frame {
    const PLACE: Place = Shared("auto_delete_mode");
    let mode = fields.load(PLACE).as_i64().unwrap_or(0);
    let deletes = check(tr("OptionsDialog", "De&lete .torrent file afterwards ").trim(), mode > 0);
    deletes.set_use_underline(true);
    deletes.set_tooltip_text(Some(&tr("OptionsDialog", "Whether the .torrent file should be deleted after adding it")));
    let cancelled = check(&tr("OptionsDialog", "Also when addition is cancelled"), mode == 2);
    cancelled.set_tooltip_text(Some(&tr("OptionsDialog", "Also delete .torrent files whose addition was cancelled")));
    let warning = Label::builder()
        .label(tr("OptionsDialog", "Warning! Data loss possible!"))
        .css_classes(["error"])
        .visible(false)
        .build();
    warning.set_tooltip_markup(Some(&about_deletion()));
    let shown = warning.clone();
    deletes.connect_toggled(move |switch| shown.set_visible(switch.is_active()));
    for switch in [&deletes, &cancelled] {
        let changed = fields.changed();
        switch.connect_toggled(move |_| changed());
    }
    let content = column();
    append(&content, &[&cancelled, &warning]);
    follow(&deletes, &content);
    let frame = framed("", &content);
    frame.set_label_widget(Some(&deletes));
    fields.add(move || {
        let mode = match (deletes.is_active(), cancelled.is_active()) {
            (false, _) => 0,
            (true, false) => 1,
            (true, true) => 2,
        };
        vec![(PLACE, mode.into())]
    });
    frame
}

fn saving(fields: &Fields) -> gtk4::Box {
    let saving = column();
    let mode = fields.choice(
        Shared("auto_tmm_enabled"),
        &[(&tr("OptionsDialog", "Manual"), false), (&tr("OptionsDialog", "Automatic"), true)],
    );
    mode.set_tooltip_text(Some(&tr(
        "OptionsDialog",
        "Automatic: Various torrent properties (e.g. save path) will be decided by the associated \
        category\nManual: Various torrent properties (e.g. save path) must be assigned manually",
    )));
    let torrent = [
        (&tr("OptionsDialog", "Relocate torrent"), true),
        (&tr("OptionsDialog", "Switch torrent to Manual Mode"), false),
    ];
    let affected = [
        (&tr("OptionsDialog", "Relocate affected torrents"), true),
        (&tr("OptionsDialog", "Switch affected torrents to Manual Mode"), false),
    ];
    let reactions = table(&[
        (&tr("OptionsDialog", "Default Torrent Management Mode:"), &mode),
        (
            &tr("OptionsDialog", "When Torrent Category changed:"),
            &fields.choice(Shared("torrent_changed_tmm_enabled"), &torrent),
        ),
        (
            &tr("OptionsDialog", "When Default Save/Incomplete Path changed:"),
            &fields.choice(Shared("save_path_changed_tmm_enabled"), &affected),
        ),
        (
            &tr("OptionsDialog", "When Category Save Path changed:"),
            &fields.choice(Shared("category_changed_tmm_enabled"), &affected),
        ),
    ]);
    let categories = fields
        .check(Shared("use_category_paths_in_manual_mode"), &tr("OptionsDialog", "Use Category paths in Manual Mode"));
    categories.set_tooltip_text(Some(&tr(
        "OptionsDialog",
        "Resolve relative Save Path against appropriate Category path instead of Default one",
    )));
    let save = fields.path(Shared("save_path"), PathField::new(&tr("OptionsDialog", "Choose a save directory")));
    let uses_other =
        fields.check(Shared("temp_path_enabled"), &tr("OptionsDialog", "Use another path for incomplete torrents:"));
    let other = fields.path(Shared("temp_path"), PathField::new(&tr("OptionsDialog", "Choose a save directory")));
    follow(&uses_other, &other.widget);
    append(&saving, &[&reactions, &categories, &label(&tr("OptionsDialog", "Default Save Path:")), &save.widget]);
    append(&saving, &[&uses_other, &other.widget]);
    saving
}

fn mail(fields: &Fields) -> gtk4::Frame {
    let mail = column();
    let entry = |name, example: &str, tooltip: &str| {
        let entry = fields.text(Shared(name));
        entry.set_placeholder_text(Some(example));
        entry.set_tooltip_text(Some(tooltip));
        entry
    };
    let sender = &tr("OptionsDialog", "Provide the sending email address.");
    let from = entry("mail_notification_sender", "Millrace_notification@example.com", sender);
    let to = entry("mail_notification_email", "", &about_recipients());
    let server = entry("mail_notification_smtp", "smtp.example.com:465", &about_server());
    let names = [
        (tr("OptionsDialog", "None"), "None"),
        (tr("OptionsDialog", "STARTTLS"), "STARTTLS"),
        (tr("OptionsDialog", "SMTPS"), "SMTPS"),
    ];
    let encryption = fields.choice(Shared("mail_notification_encryption_type"), &names);
    encryption.set_tooltip_markup(Some(&about_encryptions()));
    let port = label("");
    let shown = port.clone();
    let show_port = Rc::new(move |index: u32| {
        let text = ENCRYPTIONS
            .get(index as usize)
            .map(|(_, port)| fill(&tr("OptionsDialog", "Default port: %1"), &[&port.to_string()]));
        shown.set_text(&text.unwrap_or_default());
    });
    show_port(encryption.selected());
    encryption.connect_selected_notify(move |choice| show_port(choice.selected()));
    let encryption = row(&[encryption.upcast_ref(), port.upcast_ref()]);
    mail.append(&table(&[
        (&tr_as("OptionsDialog", "From:", "From sender"), &from),
        (&tr_as("OptionsDialog", "To:", "To receiver"), &to),
        (&tr("OptionsDialog", "SMTP server:"), &server),
        (&tr("OptionsDialog", "SMTP encryption:"), &encryption),
    ]));
    let password = fields.text(Shared("mail_notification_password"));
    password.set_visibility(false);
    let account = table(&[
        (&tr("OptionsDialog", "Username:"), &fields.text(Shared("mail_notification_username"))),
        (&tr("OptionsDialog", "Password:"), &password),
    ]);
    mail.append(
        &fields.group(Shared("mail_notification_auth_enabled"), &tr("OptionsDialog", "Authentication"), &account).0,
    );
    let test = Button::builder()
        .label(tr("OptionsDialog", "Send test email"))
        .action_name("options.test-mail")
        .halign(Align::Start)
        .build();
    mail.append(&test);
    fields
        .group_with_key(
            Shared("mail_notification_enabled"),
            &tr("OptionsDialog", "Email notification &upon download completion"),
            &mail,
        )
        .0
}
