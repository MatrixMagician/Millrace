//! The options for the WebUI. Ported from upstream's `optionsdialog.cpp` and `optionsdialog.ui`.

use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{Button, CheckButton, Entry, Image, Label, UriLauncher, Window, gio::Cancellable};
use mr_config::Utf8Path;
use mr_webapi::{WebUiStatus, has_certificates, has_private_key, is_valid_api_key};

use crate::add_dialog::{framed, row};
use crate::icons;
use crate::number_field::name_least;
use crate::option_fields::{Fields, Numbers, Place, follow};
use crate::option_pages::{append, column, label, link, table, with_unit};
use crate::path_field::{Kinds, PathField};
use crate::texts::{fill, tr};

use Place::{Flag, Shared};

/// A title and a text.
type Problem = (Cow<'static, str>, Cow<'static, str>);

/// Parts of the page that the dialog has to look at.
pub struct WebPage {
    pub widget: gtk4::Box,
    pub api_key: ApiKey,
    is_enabled: CheckButton,
    username: Entry,
    password: Entry,
    is_alternative: CheckButton,
    folder: Entry,
}

/// The key of the Web API. The user sees only its ends.
#[derive(Clone)]
pub struct ApiKey {
    key: Rc<RefCell<String>>,
    entry: Entry,
    copy: Button,
    renew: Button,
    delete: Button,
}

impl ApiKey {
    fn new(key: String) -> Self {
        let button = |icon: &str, action: &str| {
            Button::builder().icon_name(icons::name(icon)).action_name(format!("options.{action}")).build()
        };
        let entry = Entry::builder()
            .editable(false)
            .hexpand(true)
            .placeholder_text(tr("OptionsDialog", "Generate a key"))
            .build();
        let (copy, renew) = (button("edit-copy", "copy-api-key"), button("view-refresh", "renew-api-key"));
        let delete = button("list-remove", "delete-api-key");
        copy.set_tooltip_text(Some(&tr("OptionsDialog", "Copy API key")));
        delete.set_tooltip_text(Some(&tr("OptionsDialog", "Delete API key")));
        let api_key = Self { key: Rc::default(), entry, copy, renew, delete };
        api_key.set(key);
        api_key
    }

    /// Empty if there is none.
    pub fn get(&self) -> String {
        self.key.borrow().clone()
    }

    pub fn set(&self, key: String) {
        let key = if is_valid_api_key(&key) { key } else { String::new() };
        let has_key = !key.is_empty();
        self.entry.set_text(&mask(&key));
        [self.entry.upcast_ref::<gtk4::Widget>(), self.copy.upcast_ref(), self.delete.upcast_ref()]
            .iter()
            .for_each(|part| part.set_sensitive(has_key));
        let renew =
            if has_key { tr("OptionsDialog", "Rotate API key") } else { tr("OptionsDialog", "Generate API key") };
        self.renew.set_tooltip_text(Some(&renew));
        self.key.replace(key);
    }
}

/// The first 4 and the last 6 characters stay.
fn mask(key: &str) -> String {
    let count = key.chars().count();
    let hide = |(index, letter)| if index < 4 || index + 6 >= count { letter } else { '•' };
    key.chars().enumerate().map(hide).collect()
}

/// Why this login cannot be used. An empty password stands for the one in the settings.
fn login_problem(username: &str, password: &str, has_password: bool) -> Option<Problem> {
    if username.encode_utf16().count() < 3 {
        return Some((
            tr("OptionsDialog", "Length Error"),
            tr("OptionsDialog", "The WebUI username must be at least 3 characters long."),
        ));
    }
    if username.contains(':') {
        return Some((
            tr("OptionsDialog", "Character Error"),
            tr("OptionsDialog", "The WebUI username must not contain a colon."),
        ));
    }
    let keeps_password = password.is_empty() && has_password;
    (password.encode_utf16().count() < 6 && !keeps_password).then_some((
        tr("OptionsDialog", "Length Error"),
        tr("OptionsDialog", "The WebUI password must be at least 6 characters long."),
    ))
}

impl WebPage {
    /// What keeps the options from being applied.
    pub fn problem(&self, has_password: bool) -> Option<Problem> {
        let login = || login_problem(&self.username.text(), &self.password.text(), has_password);
        let is_blank = self.is_alternative.is_active() && self.folder.text().trim().is_empty();
        let location = (
            tr("OptionsDialog", "Location Error"),
            tr("OptionsDialog", "The alternative WebUI files location cannot be blank."),
        );
        if self.is_enabled.is_active() { login() } else { None }.or_else(|| is_blank.then_some(location))
    }

    /// While the WebUI is off, a wrong login does not keep the user from applying the rest. It is not written then.
    pub fn has_username(&self) -> bool {
        login_problem(&self.username.text(), "", true).is_none()
    }

    pub fn has_password(&self) -> bool {
        login_problem("name", &self.password.text(), false).is_none()
    }
}

/// A file with a sign that tells whether it can be used.
fn secret(
    fields: &Fields,
    name: &'static str,
    title: &str,
    kinds: Kinds<'_>,
    is_valid: fn(&Utf8Path) -> bool,
) -> gtk4::Box {
    let sign = Image::new();
    let show = |sign: &Image, is_valid| {
        sign.set_icon_name(Some(&icons::name(if is_valid { "security-high" } else { "security-low" })));
    };
    let file = fields.path(Shared(name), PathField::for_file(title, kinds));
    show(&sign, is_valid(&file.path()));
    let line = row(&[sign.upcast_ref(), file.widget.upcast_ref()]);
    file.entry.connect_changed(move |entry| show(&sign, is_valid(entry.text().trim().into())));
    line
}

pub fn web(fields: &Fields, status: &WebUiStatus) -> WebPage {
    let page = column();
    if let WebUiStatus::Failed(reason) = status {
        let text = fill(&tr("OptionsDialog", "WebUI configuration failed. Reason: %1"), &[reason]);
        page.append(&Label::builder().label(text).css_classes(["error"]).wrap(true).xalign(0.0).build());
    }
    let address = fields.trimmed(Shared("web_ui_address"));
    address.set_tooltip_text(Some(&tr(
        "OptionsDialog",
        "IP address that the Web UI will bind to.\nSpecify an IPv4 or IPv6 address. You can specify \
        \"0.0.0.0\" for any IPv4 address,\n\"::\" for any IPv6 address, or \"*\" for both IPv4 and \
        IPv6.",
    )));
    let port = fields.number(Shared("web_ui_port"), Numbers::new(1, 65_535));
    page.append(&table(&[(&tr("OptionsDialog", "IP address:"), &address), (&tr("OptionsDialog", "Port:"), &port)]));
    page.append(
        &fields.check(
            Shared("web_ui_upnp"),
            &tr("OptionsDialog", "Use UPnP / NAT-PMP to forward the port from my router"),
        ),
    );

    let certificates: Kinds = &[(&tr("OptionsDialog", "Certificate"), &["*.cer", "*.crt", "*.pem"])];
    let keys: Kinds = &[(&tr("OptionsDialog", "Private key"), &["*.key", "*.pem"])];
    let https = column();
    let certificate = secret(
        fields,
        "web_ui_https_cert_path",
        &tr("OptionsDialog", "Select certificate"),
        certificates,
        has_certificates,
    );
    let key =
        secret(fields, "web_ui_https_key_path", &tr("OptionsDialog", "Select private key"), keys, has_private_key);
    let about = "https://httpd.apache.org/docs/current/ssl/ssl_faq.html#aboutcerts";
    append(
        &https,
        &[&table(&[(&tr("OptionsDialog", "Certificate:"), &certificate), (&tr("OptionsDialog", "Key:"), &key)])],
    );
    let information = tr(
        "OptionsDialog",
        "<a href=https://httpd.apache.org/docs/current/ssl/ssl_faq.html#aboutcerts>Information about certificates</a>",
    );
    https.append(&link(&information, about));
    page.append(
        &fields.group_with_key(Shared("use_https"), &tr("OptionsDialog", "&Use HTTPS instead of HTTP"), &https).0,
    );

    let username = fields.text(Shared("web_ui_username"));
    let password = fields.text(Shared("web_ui_password"));
    password.set_visibility(false);
    password.set_placeholder_text(Some(&tr("OptionsDialog", "Change current password")));
    let api_key = ApiKey::new(fields.string(Shared("web_ui_api_key")));
    page.append(&framed(
        &tr("OptionsDialog", "Authentication"),
        &authentication(fields, &username, &password, &api_key),
    ));

    let alternative = column();
    let folder = fields.path(
        Shared("alternative_webui_path"),
        PathField::for_existing(&tr("OptionsDialog", "Choose Alternative UI files location")),
    );
    let list = "https://github.com/qbittorrent/qBittorrent/wiki/List-of-known-alternate-WebUIs";
    let known = tr(
        "OptionsDialog",
        "<a href=\"https://github.com/qbittorrent/qBittorrent/wiki/List-of-known-alternate-WebUIs\">List of \
        alternative WebUI</a>",
    );
    append(&alternative, &[&label(&tr("OptionsDialog", "Files location:")), &folder.widget, &link(&known, list)]);
    let (frame, is_alternative) =
        fields.group(Shared("alternative_webui_enabled"), &tr("OptionsDialog", "Use alternative WebUI"), &alternative);
    page.append(&frame);
    page.append(&framed(&tr("OptionsDialog", "Security"), &security(fields)));

    let (headers, view) = fields.lines(Shared("web_ui_custom_http_headers"));
    view.set_tooltip_text(Some(&tr("OptionsDialog", "Header: value pairs, one per line")));
    let shows_headers = Shared("web_ui_use_custom_http_headers_enabled");
    page.append(&fields.group(shows_headers, &tr("OptionsDialog", "Add custom HTTP headers"), &headers).0);

    let proxies = column();
    let trusted = fields.text(Shared("web_ui_reverse_proxies_list"));
    trusted.set_tooltip_text(Some(&tr(
        "OptionsDialog",
        "Specify reverse proxy IPs (or subnets, e.g. 0.0.0.0/24) in order to use forwarded client \
        address (X-Forwarded-For header). Use ';' to split multiple entries.",
    )));
    let examples = "https://github.com/qbittorrent/qBittorrent/wiki#reverse-proxy-setup-for-webui-access";
    append(&proxies, &[&table(&[(&tr("OptionsDialog", "Trusted proxies list:"), &trusted)])]);
    let title = tr(
        "OptionsDialog",
        "<a href=https://github.com/qbittorrent/qBittorrent/wiki#reverse-proxy-setup-for-webui-access>Reverse proxy \
        setup examples</a>",
    );
    proxies.append(&link(&title, examples));
    page.append(
        &fields
            .group(
                Shared("web_ui_reverse_proxy_enabled"),
                &tr("OptionsDialog", "Enable reverse proxy support"),
                &proxies,
            )
            .0,
    );
    page.append(&dynamic_dns(fields));

    let widget = column();
    let title = &tr("OptionsDialog", "Web User Interface (Remote control)");
    // Upstream's program with a window has it off until the user turns it on.
    let (frame, is_enabled) = fields.group(Flag("WebUI/Enabled", false), title, &page);
    widget.append(&frame);
    WebPage { widget, api_key, is_enabled, username, password, is_alternative, folder: folder.entry }
}

fn authentication(fields: &Fields, username: &Entry, password: &Entry, api_key: &ApiKey) -> gtk4::Box {
    let content = column();
    content.append(&framed(
        &tr("OptionsDialog", "User"),
        &table(&[(&tr("OptionsDialog", "Username:"), username), (&tr("OptionsDialog", "Password:"), password)]),
    ));
    let ApiKey { entry, copy, renew, delete, .. } = api_key;
    let key = row(&[
        label(&tr("OptionsDialog", "Key:")).upcast_ref(),
        entry.upcast_ref(),
        copy.upcast_ref(),
        renew.upcast_ref(),
        delete.upcast_ref(),
    ]);
    content.append(&framed(&tr("OptionsDialog", "API Key"), &key));
    content.append(
        &fields
            .check(Shared("bypass_local_auth"), &tr("OptionsDialog", "Bypass authentication for clients on localhost")),
    );
    let bypass = fields.check(
        Shared("bypass_auth_subnet_whitelist_enabled"),
        &tr("OptionsDialog", "Bypass authentication for clients in whitelisted IP subnets"),
    );
    let subnets = Button::builder()
        .label(tr("OptionsDialog", "IP subnet whitelist..."))
        .action_name("options.subnets")
        .halign(gtk4::Align::Start)
        .build();
    // The action decides whether a button can be used, so the row around it does that here.
    let line = row(&[subnets.upcast_ref()]);
    follow(&bypass, &line);
    append(&content, &[&bypass, &line]);
    let number = |name, least, name_of_least: Option<&str>| {
        let field = fields.number(Shared(name), Numbers::new(least, i32::MAX));
        name_of_least.inspect(|name| name_least(&field, name));
        field
    };
    content.append(&table(&[
        (
            &tr("OptionsDialog", "Ban client after consecutive failures:"),
            &number("web_ui_max_auth_fail_count", 0, Some(&tr("OptionsDialog", "Never"))),
        ),
        (
            &tr("OptionsDialog", "ban for:"),
            &with_unit(&number("web_ui_ban_duration", 1, None), &tr("OptionsDialog", " sec")),
        ),
        (
            &tr("OptionsDialog", "Session timeout:"),
            &with_unit(
                &number("web_ui_session_timeout", 0, Some(&tr("OptionsDialog", "Disabled"))),
                &tr("OptionsDialog", " sec"),
            ),
        ),
        (
            &tr("OptionsDialog", "Sessions count limit:"),
            &number("web_ui_sessions_count_limit", 0, Some(&tr("OptionsDialog", "Unlimited"))),
        ),
    ]));
    content
}

fn security(fields: &Fields) -> gtk4::Box {
    let security = column();
    for (name, title) in [
        ("web_ui_clickjacking_protection_enabled", &tr("OptionsDialog", "Enable clickjacking protection")),
        ("web_ui_csrf_protection_enabled", &tr("OptionsDialog", "Enable Cross-Site Request Forgery (CSRF) protection")),
        (
            "web_ui_secure_cookie_enabled",
            &tr("OptionsDialog", "Enable cookie Secure flag (requires HTTPS or localhost connection)"),
        ),
    ] {
        security.append(&fields.check(Shared(name), title));
    }
    let domains = fields.text(Shared("web_ui_domain_list"));
    domains.set_tooltip_text(Some(&tr(
        "OptionsDialog",
        "Whitelist for filtering HTTP Host header values.\nIn order to defend against DNS rebinding \
        attack,\nyou should put in domain names used by WebUI server.\n\nUse ';' to split multiple \
        entries. Can use wildcard '*'.",
    )));
    let domains = table(&[(&tr("OptionsDialog", "Server domains:"), &domains)]);
    let title = &tr("OptionsDialog", "Enable Host header validation");
    security.append(&fields.group(Shared("web_ui_host_header_validation_enabled"), title, &domains).0);
    security
}

fn dynamic_dns(fields: &Fields) -> gtk4::Frame {
    const SITES: [&str; 2] = ["https://account.dyn.com/entrance/", "https://www.noip.com/remote-access"];
    let service = fields.choice(Shared("dyndns_service"), &[("DynDNS", 0), ("No-IP", 1)]);
    let register = Button::with_label(&tr("OptionsDialog", "Register"));
    let chosen = service.clone();
    register.connect_clicked(move |button| {
        let window = button.root().and_downcast::<Window>();
        if let Some(site) = SITES.get(chosen.selected() as usize) {
            UriLauncher::new(site).launch(window.as_ref(), None::<&Cancellable>, |_| ());
        }
    });
    let password = fields.text(Shared("dyndns_password"));
    password.set_visibility(false);
    let content = table(&[
        (&tr("OptionsDialog", "Service:"), &row(&[service.upcast_ref(), register.upcast_ref()])),
        (&tr("OptionsDialog", "Domain name:"), &fields.text(Shared("dyndns_domain"))),
        (&tr("OptionsDialog", "Username:"), &fields.text(Shared("dyndns_username"))),
        (&tr("OptionsDialog", "Password:"), &password),
    ]);
    fields.group_with_key(Shared("dyndns_enabled"), &tr("OptionsDialog", "Upda&te my dynamic domain name"), &content).0
}

#[cfg(test)]
mod tests {
    use super::{login_problem, mask};

    #[test]
    fn a_key_shows_only_its_ends() {
        assert_eq!(mask("qbt_abcdefghijklmnop"), "qbt_••••••••••klmnop");
        assert_eq!(mask(""), "");
    }

    #[test]
    fn logins_are_checked() {
        let title = |name, password, has| login_problem(name, password, has).map(|(_, text)| text);
        assert_eq!(title("admin", "", true), None);
        assert_eq!(title("admin", "secret", false), None);
        assert!(title("ad", "secret", true).unwrap().contains("username must be at least 3"));
        assert!(title("ad:min", "secret", true).unwrap().contains("colon"));
        assert!(title("admin", "", false).unwrap().contains("password"));
        assert!(title("admin", "short", true).unwrap().contains("password"));
    }
}
