//! Shows an RSS article. Ported from `RSSWidget::renderArticle` and `htmlbrowser.cpp` in upstream.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::glib::Propagation;
use gtk4::prelude::*;
use gtk4::{
    EventControllerMotion, GestureClick, IconLookupFlags, IconTheme, Label, Orientation, Picture, ScrolledWindow,
    TextBuffer, TextTag, TextView, TextWindowType, WrapMode, gdk, glib, pango,
};
use mr_net::time::short_date;
use mr_rss::ArticleView;

use crate::article_html::{Piece, Style, is_web, read};
use crate::favicons::Fetched;
use crate::icons;
use crate::texts::tr;

pub struct ArticlePane {
    pub widget: gtk4::Box,
    header: gtk4::Box,
    text: TextView,
    /// Those of the article that shows.
    links: RefCell<Vec<(TextTag, String)>>,
    shown: RefCell<Option<(ArticleView, bool)>>,
    describe: Box<dyn Fn(&ArticleView) -> String>,
    fetch: Box<dyn Fn(String) -> Fetched>,
    on_link: Box<dyn Fn(&str)>,
}

impl ArticlePane {
    /// `describe` returns the text of an article, `fetch` gets images, and `on_link` the address of a link that the user
    /// clicks.
    pub fn new(
        describe: impl Fn(&ArticleView) -> String + 'static,
        fetch: impl Fn(String) -> Fetched + 'static,
        on_link: impl Fn(&str) + 'static,
    ) -> Rc<Self> {
        let header = gtk4::Box::new(Orientation::Vertical, 0);
        let text = TextView::builder()
            .editable(false)
            .cursor_visible(false)
            .wrap_mode(WrapMode::WordChar)
            .left_margin(5)
            .right_margin(5)
            .top_margin(5)
            .build();
        let widget = gtk4::Box::new(Orientation::Vertical, 0);
        widget.append(&header);
        widget.append(&ScrolledWindow::builder().child(&text).hexpand(true).vexpand(true).build());
        let pane = Rc::new(Self {
            widget,
            header,
            text,
            links: RefCell::default(),
            shown: RefCell::default(),
            describe: Box::new(describe),
            fetch: Box::new(fetch),
            on_link: Box::new(on_link),
        });
        let click = GestureClick::builder().button(gdk::BUTTON_PRIMARY).build();
        let weak = Rc::downgrade(&pane);
        click.connect_released(move |_, _, x, y| {
            let Some(pane) = weak.upgrade() else { return };
            // Marking text over a link does not open it.
            if let Some(link) = pane.link_at(x, y).filter(|_| !pane.text.buffer().has_selection()) {
                (pane.on_link)(&link);
            }
        });
        pane.text.add_controller(click);
        let motion = EventControllerMotion::new();
        let weak = Rc::downgrade(&pane);
        motion.connect_motion(move |_, x, y| {
            let Some(pane) = weak.upgrade() else { return };
            let link = pane.link_at(x, y);
            pane.text.set_cursor_from_name(Some(if link.is_some() { "pointer" } else { "text" }));
        });
        pane.text.add_controller(motion);
        pane
    }

    fn link_at(&self, x: f64, y: f64) -> Option<String> {
        let (x, y) = self.text.window_to_buffer_coords(TextWindowType::Widget, x as i32, y as i32);
        let tags = self.text.iter_at_location(x, y)?.tags();
        self.links.borrow().iter().find(|(tag, _)| tags.contains(tag)).map(|(_, link)| link.clone())
    }

    /// The name of the feed shows only if `with_feed`. An article that shows already stays as the user scrolled it.
    pub fn show(self: &Rc<Self>, article: Option<&ArticleView>, with_feed: bool) {
        // Whether it was read does not show here, and neither does the place of the feed.
        let shown = |article: &ArticleView| ArticleView { is_read: false, path: String::new(), ..article.clone() };
        let new = article.map(|article| (shown(article), with_feed));
        if *self.shown.borrow() == new {
            return;
        }
        self.shown.replace(new);
        while let Some(line) = self.header.first_child() {
            self.header.remove(&line);
        }
        self.links.borrow_mut().clear();
        let Some(article) = article else { return self.text.set_buffer(Some(&TextBuffer::new(None))) };
        self.fill_header(article, with_feed);
        self.fill(&(self.describe)(article), &article.link);
    }

    /// Shows a text of our own, without a header.
    pub fn show_html(self: &Rc<Self>, html: &str) {
        self.fill(html, "");
    }

    fn fill(self: &Rc<Self>, html: &str, link: &str) {
        // Each text has its own tags.
        let buffer = TextBuffer::new(None);
        self.text.set_buffer(Some(&buffer));
        for piece in read(html, link) {
            match piece {
                Piece::Text(text, style) => {
                    let tag = tag_for(&style);
                    buffer.tag_table().add(&tag);
                    buffer.insert_with_tags(&mut buffer.end_iter(), &text, &[&tag]);
                    if let Some(link) = style.link {
                        self.links.borrow_mut().push((tag, link));
                    }
                }
                Piece::Image(address, link) => self.add_image(&buffer, address, link),
            }
        }
    }

    fn fill_header(self: &Rc<Self>, article: &ArticleView, with_feed: bool) {
        let add = |markup: &str, class: &str| {
            let label = Label::builder().label(markup).use_markup(true).xalign(0.0).wrap(true).selectable(true);
            let label = label.wrap_mode(pango::WrapMode::WordChar).css_classes([class]).build();
            // Otherwise the first line gets the focus, which marks all of it.
            label.set_focusable(false);
            self.header.append(&label);
            label
        };
        let escape = |text: &str| glib::markup_escape_text(text).to_string();
        add(&format!("<b>{}</b>", escape(&article.title)), "article-title");
        let date = article.date.map(|date| short_date(date.div_euclid(1000))).unwrap_or_default();
        let feed = if with_feed { article.feed_title.as_str() } else { "" };
        for (title, value) in [
            (tr("RSSWidget", "Date: "), date.as_str()),
            (tr("RSSWidget", "Feed: "), feed),
            (tr("RSSWidget", "Author: "), &article.author),
        ] {
            if !value.is_empty() {
                add(&format!("<b>{title}</b>{}", escape(value)), "article-line");
            }
        }
        if !article.link.is_empty() {
            let label = add(
                &format!("<a href=\"{}\"><b>{}</b></a>", escape(&article.link), tr("RSSWidget", "Open link")),
                "article-line",
            );
            let weak = Rc::downgrade(self);
            label.connect_activate_link(move |_, link| {
                // A feed must not make the program open a file of the user.
                weak.upgrade().filter(|_| is_web(link) || link.starts_with("magnet:")).inspect(|pane| {
                    (pane.on_link)(link);
                });
                Propagation::Stop
            });
        }
    }

    fn add_image(self: &Rc<Self>, buffer: &TextBuffer, address: String, link: Option<String>) {
        let picture = Picture::builder().can_shrink(false).build();
        let anchor = buffer.create_child_anchor(&mut buffer.end_iter());
        self.text.add_child_at_anchor(&picture, &anchor);
        if let Some(link) = link {
            picture.set_cursor_from_name(Some("pointer"));
            let click = GestureClick::builder().button(gdk::BUTTON_PRIMARY).build();
            let weak = Rc::downgrade(self);
            click.connect_released(move |_, _, _, _| {
                weak.upgrade().inspect(|pane| (pane.on_link)(&link));
            });
            picture.add_controller(click);
        }
        let (image, weak) = ((self.fetch)(address), picture.downgrade());
        glib::spawn_future_local(async move {
            let image = image.await.and_then(|data| gdk::Texture::from_bytes(&glib::Bytes::from_owned(data)).ok());
            // Another article may show by now.
            let Some(picture) = weak.upgrade() else { return };
            match image {
                Some(image) => picture.set_paintable(Some(&image)),
                None => picture.set_paintable(Some(&warning(&picture))),
            }
        });
    }
}

/// Stands for an image that cannot be loaded.
fn warning(widget: &Picture) -> gtk4::IconPaintable {
    let theme = IconTheme::for_display(&widget.display());
    let (scale, direction) = (widget.scale_factor(), widget.direction());
    theme.lookup_icon(&icons::name("dialog-warning"), &[], 32, scale, direction, IconLookupFlags::empty())
}

fn tag_for(style: &Style) -> TextTag {
    let tag = TextTag::new(None);
    if style.is_bold || style.is_heading {
        tag.set_weight(700);
    }
    if style.is_heading {
        tag.set_scale(1.3);
    }
    if style.is_italic {
        tag.set_style(pango::Style::Italic);
    }
    if style.is_underlined || style.link.is_some() {
        tag.set_underline(pango::Underline::Single);
    }
    tag.set_strikethrough(style.is_struck);
    if style.is_monospace {
        tag.set_family(Some("monospace"));
    }
    if style.link.is_some() {
        // Readable on a light and on a dark background.
        tag.set_foreground_rgba(Some(&gdk::RGBA::new(0.21, 0.52, 0.89, 1.0)));
    }
    tag
}
