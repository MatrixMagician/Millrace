//! The cookies that downloads send. Ported from upstream's `cookiesdialog.cpp` and `cookiesmodel.cpp`.

use std::borrow::Cow;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::gio::ListStore;
use gtk4::glib::{BoxedAnyObject, DateTime, TimeZone};
use gtk4::prelude::*;
use gtk4::{
    Button, ColumnView, ColumnViewColumn, EditableLabel, ListItem, MultiSelection, ScrolledWindow,
    SignalListItemFactory, SortType, Window,
};
use mr_config::SettingsStore;
use mr_net::{Cookie, Downloader};

use crate::add_dialog::row;
use crate::column_layout::ColumnLayout;
use crate::dialogs::{add_buttons, new_dialog};
use crate::icons;
use crate::row_style::stripe;
use crate::saved_size::keep_size;
use crate::texts::tr;

/// How the user reads and writes a date, in local time.
const DATE: &str = "%Y-%m-%d %H:%M";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Column {
    Domain,
    Path,
    Name,
    Value,
    Expires,
}

impl Column {
    const ALL: [Self; 5] = [Self::Domain, Self::Path, Self::Name, Self::Value, Self::Expires];

    fn title(self) -> Cow<'static, str> {
        match self {
            Self::Domain => tr("CookiesModel", "Domain"),
            Self::Path => tr("CookiesModel", "Path"),
            Self::Name => tr("CookiesModel", "Name"),
            Self::Value => tr("CookiesModel", "Value"),
            Self::Expires => tr("CookiesModel", "Expiration Date"),
        }
    }

    fn text(self, cookie: &Cookie) -> String {
        match self {
            Self::Domain => cookie.domain.clone(),
            Self::Path => cookie.path.clone(),
            Self::Name => cookie.name.clone(),
            Self::Value => cookie.value.clone(),
            Self::Expires => cookie.expires.map(date).unwrap_or_default(),
        }
    }

    /// Text that is no date changes nothing.
    fn set(self, cookie: &mut Cookie, text: &str) {
        match self {
            Self::Domain => cookie.domain = text.to_owned(),
            Self::Path => cookie.path = text.to_owned(),
            Self::Name => cookie.name = text.to_owned(),
            Self::Value => cookie.value = text.to_owned(),
            // The seconds do not show, so the same text must not cut them off.
            Self::Expires if text.trim() == self.text(cookie) => {}
            Self::Expires if text.trim().is_empty() => cookie.expires = None,
            Self::Expires => cookie.expires = seconds(text.trim()).or(cookie.expires),
        }
    }
}

fn date(seconds: i64) -> String {
    let date = DateTime::from_unix_local(seconds).and_then(|date| date.format(DATE));
    date.map(String::from).unwrap_or_default()
}

fn seconds(text: &str) -> Option<i64> {
    let (day, time) = text.split_once(' ').unwrap_or((text, "00:00"));
    let date = DateTime::from_iso8601(&format!("{day}T{}:00", time.trim()), Some(&TimeZone::local()));
    date.ok().map(|date| date.to_unix())
}

fn new_cookie() -> Cookie {
    let expires = DateTime::now_local().and_then(|now| now.add_years(2)).map(|date| date.to_unix());
    Cookie { expires: expires.ok(), ..Cookie::default() }
}

pub fn edit_cookies(parent: &Window, settings: &Arc<SettingsStore>, downloader: Downloader) {
    let (window, content) = new_dialog(parent, &tr("CookiesDialog", "Manage Cookies"));
    keep_size(&window, settings, "CookiesDialog", (780, 360));
    let store: ListStore = downloader.cookies().into_iter().map(BoxedAnyObject::new).collect();
    let selection = MultiSelection::new(Some(store.clone()));
    selection.select_item(0, true);
    let table = ColumnView::builder().model(&selection).show_column_separators(true).reorderable(true).build();
    // The stripes are always there, whatever the settings say.
    table.add_css_class("striped");
    for column in Column::ALL {
        table.append_column(&new_column(column));
    }
    // It lives as long as the table.
    ColumnLayout::new(&table, settings, "CookiesDialogColumns", "Domain", SortType::Ascending);
    content.append(&ScrolledWindow::builder().child(&table).has_frame(true).vexpand(true).build());

    let button = |icon, tooltip| Button::builder().icon_name(icons::name(icon)).tooltip_text(tooltip).build();
    let (add, delete) = (button("list-add", "Add cookie"), button("list-remove", "Delete selected cookies"));
    content.append(&row(&[add.upcast_ref(), delete.upcast_ref()]));
    let (cookies, selected) = (store.clone(), selection.clone());
    add.connect_clicked(move |_| {
        let rows = selected.selection();
        let place = if rows.is_empty() { 0 } else { rows.minimum() + 1 };
        cookies.insert(place, &BoxedAnyObject::new(new_cookie()));
        selected.select_item(place, true);
    });
    let cookies = store.clone();
    delete.connect_clicked(move |_| {
        let rows = selection.selection();
        let count = u32::try_from(rows.size()).unwrap_or(u32::MAX);
        // From the end, so that the others keep their places.
        (0..count).rev().map(|index| rows.nth(index)).for_each(|place| cookies.remove(place));
    });

    let (_, accept) = add_buttons(&window, &content, "OK");
    let closed = window.downgrade();
    accept.connect_clicked(move |button| {
        // A cell that is still being edited gives up its text when it loses the focus.
        button.grab_focus();
        let cookies = store.iter::<BoxedAnyObject>().flatten().map(|cookie| cookie.borrow::<Cookie>().clone());
        downloader.set_cookies(cookies.collect());
        closed.upgrade().inspect(Window::close);
    });
    window.present();
}

fn new_column(column: Column) -> ColumnViewColumn {
    let show = Rc::new(move |item: &ListItem| {
        let cookie = item.item().and_downcast::<BoxedAnyObject>();
        if let (Some(cookie), Some(label)) = (cookie, item.child().and_downcast::<EditableLabel>()) {
            label.set_text(&column.text(&cookie.borrow::<Cookie>()));
        }
    });
    let factory = SignalListItemFactory::new();
    let shown = Rc::clone(&show);
    factory.connect_setup(move |_, item| {
        let Some(item) = item.downcast_ref::<ListItem>() else { return };
        let label = EditableLabel::new("");
        let (edited, show) = (item.downgrade(), Rc::clone(&shown));
        label.connect_editing_notify(move |label| {
            let Some(item) = edited.upgrade().filter(|_| !label.is_editing()) else { return };
            if let Some(cookie) = item.item().and_downcast::<BoxedAnyObject>() {
                column.set(&mut cookie.borrow_mut::<Cookie>(), &label.text());
            }
            show(&item);
        });
        item.set_child(Some(&label));
        stripe(item);
    });
    factory.connect_bind(move |_, item| {
        item.downcast_ref::<ListItem>().inspect(|item| show(item));
    });
    let width = match column {
        Column::Value => 200,
        Column::Expires => 160,
        _ => 130,
    };
    // The menu of the header makes the names of its actions from the IDs, which must have no spaces.
    let id = format!("{column:?}");
    ColumnViewColumn::builder()
        .id(id)
        .title(column.title())
        .factory(&factory)
        .resizable(true)
        .fixed_width(width)
        .build()
}

#[cfg(test)]
mod tests {
    use mr_net::Cookie;

    use super::{Column, date};

    #[test]
    fn dates_can_be_edited() {
        let mut cookie = Cookie { expires: Some(1_800_000_042), ..Cookie::default() };
        let shown = Column::Expires.text(&cookie);
        Column::Expires.set(&mut cookie, &shown);
        assert_eq!(cookie.expires, Some(1_800_000_042));
        Column::Expires.set(&mut cookie, "tomorrow");
        assert_eq!(cookie.expires, Some(1_800_000_042));
        for (text, stored) in [("2030-02-01 10:30", "2030-02-01 10:30"), ("2031-05-06", "2031-05-06 00:00")] {
            Column::Expires.set(&mut cookie, text);
            assert_eq!(cookie.expires.map(date).as_deref(), Some(stored));
        }
        Column::Expires.set(&mut cookie, " ");
        assert_eq!(cookie.expires, None);
    }
}
