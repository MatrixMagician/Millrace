use ksni::menu::{CheckmarkItem, StandardItem};
use ksni::{Icon, MenuItem, ToolTip, TrayMethods};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::watch;

use crate::NAME;

/// What the icon in the notification area shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrayLook {
    /// The same picture in several sizes.
    pub pictures: Vec<Picture>,
    pub tooltip: String,
    pub entries: Vec<TrayEntry>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    pub width: i32,
    pub height: i32,
    /// Four bytes for each pixel: alpha, red, green and blue.
    pub argb: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TrayEntry {
    Separator,
    Action {
        /// What `TrayEvent::Chosen` tells.
        id: &'static str,
        /// An underscore stands before the access key.
        label: String,
        is_enabled: bool,
        /// `None` without a check mark.
        is_checked: Option<bool>,
        /// The data of a PNG picture. Empty without an icon.
        icon: Vec<u8>,
    },
}

/// What the user did. The text allows a window to take the focus on Wayland.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayEvent {
    Clicked(Option<String>),
    Chosen(&'static str, Option<String>),
}

/// An icon in the notification area. It goes when this is dropped.
///
/// It is on the usual session bus, wherever the `Desktop` is.
pub struct TrayIcon {
    look: watch::Sender<TrayLook>,
    /// `None` until it is known.
    is_shown: watch::Receiver<Option<bool>>,
}

impl TrayIcon {
    pub fn new(look: TrayLook) -> (Self, UnboundedReceiver<TrayEvent>) {
        let (events, happened) = unbounded_channel();
        let (shown, is_shown) = watch::channel(None);
        let item = Item { look: look.clone(), events, shown };
        let (look, wanted) = watch::channel(look);
        tokio::spawn(serve(item, wanted));
        (Self { look, is_shown }, happened)
    }

    pub fn set_look(&self, look: TrayLook) {
        self.look.send_if_modified(|old| {
            let is_new = *old != look;
            *old = look;
            is_new
        });
    }

    /// Whether the desktop has a notification area that shows the icon. This can change at any time.
    pub fn is_shown(&self) -> bool {
        self.is_shown.borrow().unwrap_or(false)
    }

    /// The same, but waits for the first answer of the desktop.
    pub fn first_answer(&self) -> impl Future<Output = bool> + use<> {
        let mut is_shown = self.is_shown.clone();
        async move { is_shown.wait_for(Option::is_some).await.is_ok_and(|shown| *shown == Some(true)) }
    }
}

async fn serve(item: Item, mut wanted: watch::Receiver<TrayLook>) {
    let shown = item.shown.clone();
    // A notification area can also come later.
    let Ok(handle) = item.assume_sni_available(true).spawn().await else {
        shown.send_replace(Some(false));
        return;
    };
    shown.send_if_modified(|shown| {
        // Otherwise the item has heard that there is none.
        let is_there = shown.is_none();
        if is_there {
            *shown = Some(true);
        }
        is_there
    });
    while wanted.changed().await.is_ok() {
        let look = wanted.borrow_and_update().clone();
        handle.update(|item| item.look = look).await;
    }
    handle.shutdown().await;
}

struct Item {
    look: TrayLook,
    events: UnboundedSender<TrayEvent>,
    shown: watch::Sender<Option<bool>>,
}

impl Item {
    fn tell(&self, event: TrayEvent) {
        // The program may be ending already.
        let _ = self.events.send(event);
    }
}

impl ksni::Tray for Item {
    fn id(&self) -> String {
        NAME.to_owned()
    }

    fn title(&self) -> String {
        NAME.to_owned()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        let icon =
            |picture: &Picture| Icon { width: picture.width, height: picture.height, data: picture.argb.clone() };
        self.look.pictures.iter().map(icon).collect()
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip { title: self.look.tooltip.clone(), ..ToolTip::default() }
    }

    fn activate(&mut self, _x: i32, _y: i32, token: Option<String>) {
        self.tell(TrayEvent::Clicked(token));
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        self.look.entries.iter().map(menu_item).collect()
    }

    fn tray_available(&self) {
        self.shown.send_replace(Some(true));
    }

    fn tray_unavailable(&self, _reason: ksni::Error) -> bool {
        self.shown.send_replace(Some(false));
        true
    }
}

fn menu_item(entry: &TrayEntry) -> MenuItem<Item> {
    let TrayEntry::Action { id, label, is_enabled, is_checked, icon } = entry else { return MenuItem::Separator };
    let (id, label, enabled, icon_data) = (*id, label.clone(), *is_enabled, icon.clone());
    let activate = Box::new(move |item: &mut Item, token| item.tell(TrayEvent::Chosen(id, token)));
    match *is_checked {
        Some(checked) => MenuItem::Checkmark(CheckmarkItem {
            label,
            enabled,
            checked,
            icon_data,
            activate,
            ..CheckmarkItem::default()
        }),
        None => MenuItem::Standard(StandardItem { label, enabled, icon_data, activate, ..StandardItem::default() }),
    }
}
