//! What the program is and what it is made of. Ported from upstream's `aboutdialog.cpp`, whose texts speak for
//! qBittorrent.

use std::rc::Rc;
use std::sync::Arc;

use gtk4::gio::Cancellable;
use gtk4::prelude::*;
use gtk4::{Align, Button, Label, Notebook, ScrolledWindow, TextView, UriLauncher, Widget, Window, glib};
use mr_config::SettingsStore;

use crate::add_dialog::framed;
use crate::article_pane::ArticlePane;
use crate::dialogs::{close, new_dialog};
use crate::option_pages::{append, column, label, table};
use crate::saved_size::keep_size;
use crate::texts::{fill, tr};

/// Upstream describes its own program here, so this is not translated.
const DESCRIPTION: &str = "A BitTorrent client for Linux, written in Rust with GTK and libtorrent-rasterbar. It is a \
    reimplementation of qBittorrent 5.3.1, and not made by the qBittorrent project.";
const LICENSE: &str = include_str!("../../../LICENSE");
const LICENSE_NOTE: &str = "The source code of Millrace is licensed under the GNU General Public License, version 2 or \
    (at your option) any later version. The program itself is licensed under version 3 or any later version, because it \
    contains images with that license. The copyright holders also permit linking it with OpenSSL and distributing the \
    result.";
const THANKS: &str = include_str!("../../../vendor/upstream/src/gui/thanks.html");
const TRANSLATORS: &str = include_str!("../../../vendor/upstream/src/gui/translators.html");

pub fn versions() -> [(&'static str, String); 4] {
    let engine = mr_engine::versions();
    let gtk = format!("{}.{}.{}", gtk4::major_version(), gtk4::minor_version(), gtk4::micro_version());
    [
        ("GTK:", gtk),
        ("libtorrent:", engine.libtorrent),
        ("OpenSSL:", engine.openssl),
        ("Rust:", env!("MILLRACE_RUST_VERSION").to_owned()),
    ]
}

fn about() -> String {
    let link = |url: &str| format!("<a href=\"{url}\">{url}</a>");
    let escape = |text: &str| glib::markup_escape_text(text);
    // The name has to stay that of the authors, which `tr` of this crate would replace by ours.
    let copyright = mr_i18n::tr("AboutDialog", "Copyright %1 2006-2026 The qBittorrent project");
    format!(
        "{DESCRIPTION}\n\n{} {}\n{} {}\n\nqBittorrent: {}\n{}",
        escape(&tr("AboutDialog", "Home Page:")),
        link("https://github.com/MatrixMagician/Millrace"),
        escape(&tr("AboutDialog", "Bug Tracker:")),
        link("https://github.com/MatrixMagician/Millrace/issues"),
        link("https://www.qbittorrent.org"),
        escape(&fill(&copyright, &["©"]))
    )
}

fn countries() -> String {
    let text = tr(
        "AboutDialog",
        "The free IP to Country Lite database by DB-IP is used for resolving the countries of peers. The database is licensed under the Creative Commons Attribution 4.0 International License",
    );
    format!("{} (<a href=\"https://db-ip.com/\">https://db-ip.com/</a>)", glib::markup_escape_text(&text))
}

pub fn show_about(parent: &Window, settings: &Arc<SettingsStore>) {
    let (window, content) = new_dialog(parent, &tr("AboutDialog", "About qBittorrent"));
    keep_size(&window, settings, "AboutDialog", (640, 480));
    let name = format!("<big><b>Millrace {}</b></big>", env!("CARGO_PKG_VERSION"));
    // Upstream's logo stands for qBittorrent, so there is none here.
    content.append(&Label::builder().label(name).use_markup(true).xalign(0.0).build());

    let pages = Notebook::builder().vexpand(true).build();
    let add = |title: &str, page: &Widget| {
        let page = ScrolledWindow::builder().child(page).build();
        pages.append_page(&page, Some(&Label::new(Some(title))));
    };
    let page = |children: &[&dyn AsRef<Widget>]| {
        let page = column();
        page.set_margin_top(12);
        page.set_margin_start(12);
        page.set_margin_end(12);
        append(&page, children);
        page.upcast::<Widget>()
    };
    add(&tr("AboutDialog", "About"), &page(&[&text(&about())]));
    let author = |name: &str, country: &str| {
        table(&[(&tr("AboutDialog", "Name:"), &label(name)), (&tr("AboutDialog", "Nationality:"), &label(country))])
    };
    add(
        &tr("AboutDialog", "Authors"),
        &page(&[
            &text("These people wrote qBittorrent, which Millrace follows."),
            &framed(&tr("AboutDialog", "Current maintainer"), &author("Sledgehammer999", &tr("AboutDialog", "Greece"))),
            &framed(&tr("AboutDialog", "Original author"), &author("Christophe Dumez", &tr("AboutDialog", "France"))),
        ]),
    );
    let panes = [(tr("AboutDialog", "Special Thanks"), THANKS), (tr("AboutDialog", "Translators"), TRANSLATORS)].map(
        |(title, html)| {
            let pane = html_page(html, &window);
            pages.append_page(&pane.widget, Some(&Label::new(Some(&title))));
            pane
        },
    );
    let license = TextView::builder().editable(false).monospace(true).left_margin(5).build();
    license.buffer().set_text(LICENSE);
    let note = text(LICENSE_NOTE);
    note.set_margin_bottom(6);
    add(&tr("AboutDialog", "License"), &page(&[&note, &license]));
    add(&tr("AboutDialog", "Software Used"), &software());
    content.append(&pages);
    content.append(&Button::builder().label(close()).action_name("window.close").halign(Align::End).build());
    // The panes answer clicks on their links.
    window.connect_destroy(move |_| {
        let _ = &panes;
    });
    window.present();
}

fn text(markup: &str) -> Label {
    let text = Label::builder().label(markup).use_markup(true).wrap(true).selectable(true).xalign(0.0).build();
    // Otherwise it gets the focus first, which marks all of it.
    text.set_focusable(false);
    text
}

/// Shows a page of upstream, where the names and links are.
pub fn html_page(html: &str, window: &Window) -> Rc<ArticlePane> {
    let window = window.downgrade();
    let open = move |link: &str| {
        UriLauncher::new(link).launch(window.upgrade().as_ref(), None::<&Cancellable>, |_| ());
    };
    let pane = ArticlePane::new(|_| String::new(), |_| Box::pin(async { None }), open);
    pane.show_html(html.split_once("<body>").map_or(html, |(_, body)| body));
    pane
}

fn software() -> Widget {
    let versions = versions();
    let labels = versions.each_ref().map(|(_, version)| {
        let label = label(version);
        label.set_selectable(true);
        label
    });
    let lines: Vec<(&str, &dyn AsRef<Widget>)> =
        versions.iter().zip(&labels).map(|((title, _), label)| (*title, label as _)).collect();
    let copy = Button::builder().label(tr("AboutDialog", "Copy to clipboard")).halign(Align::Start).build();
    let list: String = versions.iter().map(|(title, version)| format!("{title} {version}\n")).collect();
    copy.connect_clicked(move |copy| copy.clipboard().set_text(&list));
    let page = column();
    page.set_margin_top(12);
    page.set_margin_start(12);
    append(
        &page,
        &[
            &label(&tr("AboutDialog", "qBittorrent is using the following libraries:")),
            &table(&lines),
            &copy,
            &text(&countries()),
        ],
    );
    page.upcast()
}
