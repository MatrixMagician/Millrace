use std::collections::{HashMap, HashSet};

use futures_util::stream::FuturesUnordered;
use futures_util::{FutureExt, StreamExt};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use zbus::message::Type;
use zbus::{Connection, MatchRule, Message, MessageStream, Variant};

use crate::desktop::Service;
use crate::{Desktop, ID, NAME};

const NOTIFICATIONS: Service = Service {
    name: "org.freedesktop.Notifications",
    path: "/org/freedesktop/Notifications",
    interface: "org.freedesktop.Notifications",
};

/// Shows notifications. Nothing happens if the desktop has none.
pub struct Notifier(UnboundedSender<Notification>);

struct Notification {
    title: String,
    text: String,
    timeout: i32,
}

impl Notifier {
    /// The receiver gets an item whenever the user clicks one of these notifications. It ends with the notifier.
    pub fn new(desktop: &Desktop) -> (Self, UnboundedReceiver<()>) {
        let (sender, requests) = unbounded_channel();
        let (clicks, clicked) = unbounded_channel();
        let desktop = desktop.clone();
        tokio::spawn(async move {
            // Without a bus there is nobody to tell.
            let _ = serve(&desktop, requests, &clicks).await;
        });
        (Self(sender), clicked)
    }

    /// `timeout` is in milliseconds. The desktop chooses for -1, and 0 is for ever.
    pub fn show(&self, title: impl Into<String>, text: impl Into<String>, timeout: i32) {
        let _ = self.0.send(Notification { title: title.into(), text: text.into(), timeout });
    }
}

async fn serve(
    desktop: &Desktop,
    mut requests: UnboundedReceiver<Notification>,
    clicks: &UnboundedSender<()>,
) -> zbus::Result<()> {
    let bus = desktop.session().await?;
    let rule = MatchRule::builder().msg_type(Type::Signal).sender(NOTIFICATIONS.name);
    let rule = rule.path(NOTIFICATIONS.path).interface(NOTIFICATIONS.interface).build()?;
    let mut signals = MessageStream::for_match_rule(rule, bus, None).await?;
    // Other programs have notifications too.
    let mut shown = HashSet::new();
    let mut calls = FuturesUnordered::new();
    loop {
        tokio::select! {
            request = requests.recv() => match request {
                Some(notification) => calls.push(notify(bus, notification)),
                None => break,
            },
            Some(id) = calls.next() => shown.extend(id.ok()),
            signal = signals.next() => {
                let Some(signal) = signal else { return Ok(()) };
                // The reply with the ID came before the signal, but may not have been looked at.
                while let Some(Some(id)) = calls.next().now_or_never() {
                    shown.extend(id.ok());
                }
                if is_click(&signal?, &mut shown) {
                    let _ = clicks.send(());
                }
            }
        }
    }
    // The last notifications may not have been sent yet. Signals that nobody reads would block the connection.
    drop(signals);
    while calls.next().await.is_some() {}
    Ok(())
}

/// Returns the ID.
async fn notify(bus: &Connection, notification: Notification) -> zbus::Result<u32> {
    let Notification { title, text, timeout } = notification;
    let replaced = 0_u32;
    // The default action makes the notification clickable. Its label is not shown.
    let actions = vec!["default", ""];
    let hints = HashMap::from([("desktop-entry", Variant::from(ID))]);
    let arguments = (NAME, replaced, ID, title, text, actions, hints, timeout);
    NOTIFICATIONS.call(bus, "Notify", &arguments).await?.body().deserialize()
}

/// Forgets the notification if the signal says that it is closed.
fn is_click(signal: &Message, shown: &mut HashSet<u32>) -> bool {
    let (header, body) = (signal.header(), signal.body());
    match header.member().map(|member| member.as_str()) {
        Some("ActionInvoked") => body.deserialize::<(u32, &str)>().is_ok_and(|(id, _)| shown.contains(&id)),
        Some("NotificationClosed") => {
            if let Ok((id, _reason)) = body.deserialize::<(u32, u32)>() {
                shown.remove(&id);
            }
            false
        }
        _ => false,
    }
}
