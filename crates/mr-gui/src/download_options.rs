//! The options for downloads. Ported from upstream's `optionsdialog.cpp` and `optionsdialog.ui`.

use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{Align, Button, CheckButton, Label};

use crate::add_dialog::{ENABLED, check, framed, row};
use crate::option_fields::{Fields, Place, follow};
use crate::option_pages::{append, column, label, table};
use crate::path_field::PathField;
use crate::watched_list::WatchedList;

use Place::{Flag, Not, Shared};

const MERGES: Place = Flag("GUI/ConfirmActions/MergeTrackers", true);
const EXCLUDED_NAMES: &str = "Blacklist filtered file names from being downloaded from torrent(s).
Files matching any of the filters in this list will have their priority automatically set to \"Do not download\".

Use newlines to separate multiple entries. Can use wildcards as outlined below.
*: matches zero or more of any characters.
?: matches any single character.
[...]: sets of characters can be represented in square brackets.

Examples
*.exe: filter '.exe' file extension.
readme.txt: filter exact file name.
?.txt: filter 'a.txt', 'b.txt' but not 'aa.txt'.
readme[0-9].txt: filter 'readme1.txt', 'readme2.txt' but not 'readme10.txt'.";
const RECIPIENTS: &str = "Provide the recipient email address or addresses.

Separate multiple emails with a semicolon.
Separate multiple email addresses within each email with a comma.

Example:
a@x.com;b@y.com,c@z.com - send two emails: the first to just a@x.com, the second to both b@y.com and c@z.com

Note: b@y.com & c@z.com will both see each other's email addresses, whereas a@x.com will not see them nor be seen.";
const SERVER: &str = "Provide the SMTP server address for sending email notifications.

The server address can be entered either as a DNS name or an IP address (DNS name recommended).
To manually specify the server port, add a colon and then the port number to the end.

Example:
smtp.example.com:465 - connect to server smtp.example.com on port 465";
const PARAMETERS: &str = "Supported parameters (case sensitive):
    %N: Torrent name
    %L: Category
    %G: Tags (separated by comma)
    %F: Content path (same as root path for multifile torrent)
    %R: Root path (first torrent subdirectory path)
    %D: Save path
    %C: Number of files
    %Z: Torrent size (bytes)
    %T: Current tracker
    %I: Info hash v1 (or '-' if unavailable)
    %J: Info hash v2 (or '-' if unavailable)
    %K: Torrent ID (either sha-1 info hash for v1 torrent or truncated sha-256 info hash for v2/hybrid torrent)
    %M: Comment
Tip: Encapsulate parameter with quotation marks to avoid text being cut off at whitespace (e.g., \"%N\")";
/// The names in the settings with the usual ports.
const ENCRYPTIONS: [(&str, u16); 3] = [("None", 25), ("STARTTLS", 587), ("SMTPS", 465)];

pub fn downloads(fields: &Fields, watched: &WatchedList) -> gtk4::Box {
    let page = column();
    page.append(&framed("When adding a torrent", &adding(fields)));

    let preallocate = fields.check(Shared("preallocate_all"), "Pre-allocate disk space for all files");
    preallocate.set_tooltip_text(Some(
        "Allocate full file sizes on disk before starting downloads, to minimize fragmentation. Only useful for HDDs.",
    ));
    let recursive =
        fields.check(Not("Preferences/Advanced/DisableRecursiveDownload", false), "Enable recursive download dialog");
    recursive.set_tooltip_text(Some(
        "When a torrent is downloaded, offer to add torrents from any .torrent files found inside it",
    ));
    append(
        &page,
        &[
            &preallocate,
            &fields.check(Shared("incomplete_files_ext"), "Append .!qB extension to incomplete files"),
            &fields.check(Shared("use_unwanted_folder"), "Keep unselected files in \".unwanted\" folder"),
            &recursive,
        ],
    );
    page.append(&framed("Saving Management", &saving(fields)));
    page.append(&framed("Automatically add torrents from:", &watched.widget));

    let (names, view) = fields.lines(Shared("excluded_file_names"));
    view.set_tooltip_text(Some(EXCLUDED_NAMES));
    page.append(&fields.group(Shared("excluded_file_names_enabled"), "Excluded file names", &names).0);
    page.append(&mail(fields));

    let programs = column();
    for (switch, name, title) in [
        ("autorun_on_torrent_added_enabled", "autorun_on_torrent_added_program", "Run on torrent added:"),
        ("autorun_enabled", "autorun_program", "Run on torrent finished:"),
    ] {
        programs.append(&fields.group(Shared(switch), title, &fields.trimmed(Shared(name))).0);
    }
    let parameters = label(PARAMETERS);
    parameters.set_wrap(true);
    parameters.set_selectable(true);
    programs.append(&parameters);
    page.append(&framed("Run external program", &programs));
    page
}

fn adding(fields: &Fields) -> gtk4::Box {
    let adding = column();
    let front = fields.check(Flag("AddNewTorrentDialog/TopLevel", true), "Bring torrent dialog to the front");
    let (dialog, shows_dialog) = fields.group(Flag(ENABLED, true), "Display torrent content and some options", &front);
    let layouts =
        [("Original", "Original"), ("Create subfolder", "Subfolder"), ("Don't create subfolder", "NoSubfolder")];
    let layout = fields.choice(Shared("torrent_content_layout"), &layouts);
    let to_top = fields.check(Shared("add_to_top_of_queue"), "Add to top of queue");
    to_top.set_tooltip_text(Some("The torrent will be added to the top of the download queue"));
    let stopped = fields.check(Shared("add_stopped_enabled"), "Do not start the download automatically");
    stopped.set_tooltip_text(Some("The torrent will be added to download list in a stopped state"));
    let conditions = [("None", "None"), ("Metadata received", "MetadataReceived"), ("Files checked", "FilesChecked")];
    let condition = fields.choice(Shared("torrent_stop_condition"), &conditions);
    condition.set_tooltip_markup(Some(
        "<b>None</b> - No stop condition is set.\n\n\
        <b>Metadata received</b> - Torrent will stop after metadata is received. \
        <i>Torrents that have metadata initially will be added as stopped.</i>\n\n\
        <b>Files checked</b> - Torrent will stop after files are initially checked. \
        <i>This will also download metadata if it wasn't there initially.</i>",
    ));
    let condition = table(&[("Torrent stop condition:", &condition)]);
    stopped.bind_property("active", &condition, "sensitive").sync_create().invert_boolean().build();
    append(&adding, &[&dialog, &table(&[("Torrent content layout:", &layout)]), &to_top, &stopped, &condition]);

    let duplicates = column();
    duplicates.append(&fields.check(Shared("merge_trackers"), "Merge trackers to existing torrent"));
    duplicates.append(&merge_question(fields, &shows_dialog));
    adding.append(&framed("When adding a duplicate torrent", &duplicates));

    let backup = column();
    for (switch, name, title) in [
        ("torrent_files_backup_enabled", "torrent_files_backup_dir", "Store backup in:"),
        (
            "torrent_files_finished_backup_dir_enabled",
            "torrent_files_finished_backup_dir",
            "When torrent finished move backup to:",
        ),
    ] {
        let switch = fields.check(Shared(switch), title);
        let folder = fields.path(Shared(name), PathField::new("Choose backup directory"));
        follow(&switch, &folder.widget);
        append(&backup, &[&switch, &folder.widget]);
    }
    backup.append(&fields.check(Shared("remove_torrent_file_backup"), "Remove backup when removing torrent"));
    adding.append(&framed("Store backup .torrent file", &backup));
    adding.append(&deletion(fields));
    adding
}

/// The question can only come up with the dialog. Without that it is shown as off, and the setting stays.
fn merge_question(fields: &Fields, shows_dialog: &CheckButton) -> CheckButton {
    let saved = fields.flag(MERGES);
    let question = check("Ask to merge trackers for manually added torrent", saved && shows_dialog.is_active());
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
    let deletes = check("Delete .torrent file afterwards", mode > 0);
    deletes.set_tooltip_text(Some("Whether the .torrent file should be deleted after adding it"));
    let cancelled = check("Also when addition is cancelled", mode == 2);
    cancelled.set_tooltip_text(Some("Also delete .torrent files whose addition was cancelled"));
    let warning = Label::builder().label("Warning! Data loss possible!").css_classes(["error"]).visible(false).build();
    warning.set_tooltip_markup(Some(
        "By enabling these options, you can <b>irrevocably lose</b> your .torrent files!\n\n\
        When these options are enabled, Millrace will <b>delete</b> .torrent files after they were successfully (the \
        first option) or not (the second option) added to its download queue. This will be applied <b>not only</b> to \
        the files opened via \u{201c}Add torrent\u{201d} menu action but to those opened via <b>file type \
        association</b> as well\n\n\
        If you enable the second option (\u{201c}Also when addition is cancelled\u{201d}) the .torrent file <b>will \
        be deleted</b> even if you press \u{201c}<b>Cancel</b>\u{201d} in the \u{201c}Add torrent\u{201d} dialog",
    ));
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
    let mode = fields.choice(Shared("auto_tmm_enabled"), &[("Manual", false), ("Automatic", true)]);
    mode.set_tooltip_text(Some(
        "Automatic: Various torrent properties (e.g. save path) will be decided by the associated category\n\
        Manual: Various torrent properties (e.g. save path) must be assigned manually",
    ));
    let torrent = [("Relocate torrent", true), ("Switch torrent to Manual Mode", false)];
    let affected = [("Relocate affected torrents", true), ("Switch affected torrents to Manual Mode", false)];
    let reactions = table(&[
        ("Default Torrent Management Mode:", &mode),
        ("When Torrent Category changed:", &fields.choice(Shared("torrent_changed_tmm_enabled"), &torrent)),
        (
            "When Default Save/Incomplete Path changed:",
            &fields.choice(Shared("save_path_changed_tmm_enabled"), &affected),
        ),
        ("When Category Save Path changed:", &fields.choice(Shared("category_changed_tmm_enabled"), &affected)),
    ]);
    let categories = fields.check(Shared("use_category_paths_in_manual_mode"), "Use Category paths in Manual Mode");
    categories
        .set_tooltip_text(Some("Resolve relative Save Path against appropriate Category path instead of Default one"));
    let save = fields.path(Shared("save_path"), PathField::new("Choose a save directory"));
    let uses_other = fields.check(Shared("temp_path_enabled"), "Use another path for incomplete torrents:");
    let other = fields.path(Shared("temp_path"), PathField::new("Choose a save directory"));
    follow(&uses_other, &other.widget);
    append(&saving, &[&reactions, &categories, &label("Default Save Path:"), &save.widget]);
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
    let sender = "Provide the sending email address.";
    let from = entry("mail_notification_sender", "Millrace_notification@example.com", sender);
    let to = entry("mail_notification_email", "", RECIPIENTS);
    let server = entry("mail_notification_smtp", "smtp.example.com:465", SERVER);
    let encryption =
        fields.choice(Shared("mail_notification_encryption_type"), &ENCRYPTIONS.map(|(name, _)| (name, name)));
    encryption.set_tooltip_markup(Some(
        "Select the encryption type used when sending SMTP emails\n\n\
        <b>None</b>: no encryption used when sending emails\n\
        <b>(last choice if no other option)</b> <i>[Default port] : [25]</i>\n\n\
        <b>STARTTLS</b>: use STARTTLS encryption when sending emails\n\
        <b>(alternative choice if supported)</b> <i>[Default port] : [587]</i>\n\n\
        <b>SMTPS</b>: use SMTPS encryption when sending emails\n\
        <b>(best choice if supported)</b> <i>[Default port] : [465]</i>",
    ));
    let port = label("");
    let shown = port.clone();
    let show_port = Rc::new(move |index: u32| {
        let text = ENCRYPTIONS.get(index as usize).map(|(_, port)| format!("Default port: {port}"));
        shown.set_text(&text.unwrap_or_default());
    });
    show_port(encryption.selected());
    encryption.connect_selected_notify(move |choice| show_port(choice.selected()));
    let encryption = row(&[encryption.upcast_ref(), port.upcast_ref()]);
    mail.append(&table(&[
        ("From:", &from),
        ("To:", &to),
        ("SMTP server:", &server),
        ("SMTP encryption:", &encryption),
    ]));
    let password = fields.text(Shared("mail_notification_password"));
    password.set_visibility(false);
    let account = table(&[("Username:", &fields.text(Shared("mail_notification_username"))), ("Password:", &password)]);
    mail.append(&fields.group(Shared("mail_notification_auth_enabled"), "Authentication", &account).0);
    let test = Button::builder().label("Send test email").action_name("options.test-mail").halign(Align::Start).build();
    mail.append(&test);
    fields.group(Shared("mail_notification_enabled"), "Email notification upon download completion", &mail).0
}
