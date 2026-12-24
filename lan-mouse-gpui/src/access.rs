//! Which devices may control this computer.

use std::{collections::BTreeMap, time::Duration};

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;
use lan_mouse_ipc::{DEFAULT_PORT, FrontendRequest};

use crate::{
    autostart,
    client_row::{parse_port, port_text},
    controls::{
        Button, Icon, IconButton, Switch, TextField, card, divider, field_error, heading,
        mono_font, scroll_list, small_text,
    },
    daemon::{Daemon, PortError},
    style::{PlatformStyle, style},
};

/// how long a button shows that its text was copied
pub const COPIED_TIME: Duration = Duration::from_secs(2);

/// Asks whether an unknown device may control this computer.
///
/// Part of the window and never focused by itself: a popup could be confirmed
/// by accident while typing.
struct RequestCard {
    fingerprint: String,
    daemon: Entity<Daemon>,
    name: Entity<InputState>,
}

impl RequestCard {
    fn new(fingerprint: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            fingerprint,
            daemon: Daemon::global(cx),
            name: cx.new(|cx| InputState::new(window, cx).placeholder("Name, e.g. laptop")),
        }
    }

    fn allow(&mut self, cx: &mut Context<Self>) {
        let name = device_name(&self.name.read(cx).value());
        let fingerprint = self.fingerprint.clone();
        self.daemon.update(cx, |daemon, _| {
            daemon.request(FrontendRequest::AuthorizeKey(name, fingerprint));
        });
    }

    fn ignore(&mut self, cx: &mut Context<Self>) {
        self.daemon.update(cx, |daemon, cx| {
            daemon.ignore_request(&self.fingerprint);
            cx.notify();
        });
    }
}

impl Render for RequestCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let style = style(cx);
        let count = self.daemon.read(cx).requests.len();
        card(&style)
            .border_color(style.colors.accent)
            .px(px(14.))
            .py(px(12.))
            .gap(px(8.))
            .mb(px(14.))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .font_weight(style.metrics.heading_weight)
                            .child("A new device wants to control this computer"),
                    )
                    .children((count > 1).then(|| {
                        div()
                            .flex_none()
                            .text_color(style.colors.text_secondary)
                            .child(format!("1 of {count}"))
                    })),
            )
            .child(small_text(&style).child(
                "Allow it only if this matches the fingerprint shown in Lan Mouse on that device:",
            ))
            .child(fingerprint_text(&self.fingerprint, cx))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(TextField::new(&self.name, "Name of the new device")),
                    )
                    .child(
                        Button::new("ignore", "Ignore")
                            .on_click(cx.listener(|this, _, _, cx| this.ignore(cx))),
                    )
                    .child(
                        Button::new("allow", "Allow")
                            .primary()
                            .on_click(cx.listener(|this, _, _, cx| this.allow(cx))),
                    ),
            )
    }
}

/// The requests of all unknown devices, of which only the oldest is shown.
pub struct Requests {
    daemon: Entity<Daemon>,
    cards: BTreeMap<String, Entity<RequestCard>>,
}

impl Requests {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let daemon = Daemon::global(cx);
        cx.observe_in(&daemon, window, |this, _, window, cx| {
            this.update_cards(window, cx);
        })
        .detach();
        let mut this = Self {
            daemon,
            cards: Default::default(),
        };
        this.update_cards(window, cx);
        this
    }

    fn update_cards(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let requests = self.daemon.read(cx).requests.clone();
        self.cards
            .retain(|fingerprint, _| requests.contains(fingerprint));
        for fingerprint in requests {
            self.cards
                .entry(fingerprint.clone())
                .or_insert_with(|| cx.new(|cx| RequestCard::new(fingerprint, window, cx)));
        }
        cx.notify();
    }
}

impl Render for Requests {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let first = self.daemon.read(cx).requests.first();
        let card = first.and_then(|fingerprint| self.cards.get(fingerprint));
        div().flex().flex_col().flex_none().children(card.cloned())
    }
}

/// The devices that are allowed to control this computer.
pub struct AllowedDevices {
    daemon: Entity<Daemon>,
    name: Entity<InputState>,
    fingerprint: Entity<InputState>,
    port: Entity<InputState>,
    adding: bool,
    invalid: bool,
    autostart: bool,
    /// why `autostart` could not be changed
    autostart_error: Option<String>,
    /// set for a short time after copying the fingerprint
    copied: Option<Task<()>>,
    scroll: ScrollHandle,
}

impl AllowedDevices {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let daemon = Daemon::global(cx);
        cx.observe_in(&daemon, window, |this, _, window, cx| {
            this.refresh_port(window, cx);
            cx.notify();
        })
        .detach();
        let port = cx.new(|cx| InputState::new(window, cx).placeholder(DEFAULT_PORT.to_string()));
        // not on every change: each one would listen on an incomplete port
        cx.subscribe_in(&port, window, |this, _, event, window, cx| match event {
            InputEvent::Blur => this.commit_port(false, window, cx),
            InputEvent::PressEnter { .. } => this.commit_port(true, window, cx),
            _ => {}
        })
        .detach();
        let fingerprint = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Fingerprint shown on the other device")
        });
        cx.subscribe(&fingerprint, |this, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.invalid = false;
                cx.notify();
            }
        })
        .detach();
        let mut this = Self {
            daemon,
            name: cx.new(|cx| InputState::new(window, cx).placeholder("Name, e.g. laptop")),
            fingerprint,
            port,
            adding: false,
            invalid: false,
            autostart: autostart::is_enabled(),
            autostart_error: None,
            copied: None,
            scroll: Default::default(),
        };
        // the window may have been closed since then
        match this.daemon.read(cx).port_error.and_then(|error| error.port) {
            Some(port) => this.set_port(port, window, cx),
            None => this.refresh_port(window, cx),
        }
        this
    }

    fn set_port(&mut self, port: u16, window: &mut Window, cx: &mut Context<Self>) {
        let text = port_text(port);
        self.port.update(cx, |input, cx| {
            if input.value() != text {
                input.set_value(text, window, cx);
            }
        });
    }

    /// Shows the port reported by the daemon, except while it is being edited.
    fn refresh_port(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let daemon = self.daemon.read(cx);
        let Some(port) = daemon.port else {
            return;
        };
        // the error is about the text of the input
        let rejected = daemon.port_error.is_some();
        if !rejected && !self.port.focus_handle(cx).is_focused(window) {
            self.set_port(port, window, cx);
        }
    }

    fn commit_port(&mut self, retry: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(port) = parse_port(&self.port.read(cx).value()) else {
            return self.keep_port(window, cx);
        };
        let daemon = self.daemon.read(cx);
        if daemon.port == Some(port) {
            return self.keep_port(window, cx);
        }
        // don't fail again just because the input lost the focus
        let failed = daemon.port_error.and_then(|error| error.port) == Some(port);
        if !failed || retry {
            self.daemon.update(cx, |daemon, _| daemon.change_port(port));
        }
    }

    /// Goes back to the port that is in use.
    fn keep_port(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.daemon.update(cx, |daemon, cx| {
            daemon.port_error = None;
            cx.notify();
        });
        if let Some(port) = self.daemon.read(cx).port {
            self.set_port(port, window, cx);
        }
    }

    fn copy_fingerprint(&mut self, fingerprint: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(fingerprint));
        self.copied = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPIED_TIME).await;
            let _ = this.update(cx, |this, cx| {
                this.copied = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn set_adding(&mut self, adding: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.adding = adding;
        self.invalid = false;
        for input in [&self.name, &self.fingerprint] {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        if adding {
            self.name.update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }

    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(fingerprint) = parse_fingerprint(&self.fingerprint.read(cx).value()) else {
            self.invalid = true;
            return cx.notify();
        };
        let name = device_name(&self.name.read(cx).value());
        self.daemon.update(cx, |daemon, _| {
            daemon.request(FrontendRequest::AuthorizeKey(name, fingerprint));
        });
        self.set_adding(false, window, cx);
    }

    fn render_form(&self, style: &PlatformStyle, cx: &mut Context<Self>) -> impl IntoElement {
        let error = self.invalid.then(|| {
            field_error(
                "A fingerprint has 64 characters, 0 to 9 and a to f. \
                 Copy it from Lan Mouse on the other device.",
                cx,
            )
        });
        card(style)
            .p(px(12.))
            .gap(px(8.))
            .mb(px(14.))
            .child(TextField::new(&self.name, "Name of the device"))
            .child(
                TextField::new(&self.fingerprint, "Fingerprint of the device").error(self.invalid),
            )
            .children(error)
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(Button::new("cancel-allow", "Cancel").on_click(cx.listener(
                        |this, _, window, cx| {
                            this.set_adding(false, window, cx);
                        },
                    )))
                    .child(
                        Button::new("confirm-allow", "Allow Device")
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
                    ),
            )
    }

    fn render_device(
        &self,
        fingerprint: &str,
        name: &str,
        style: &PlatformStyle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = fingerprint.to_owned();
        let remove = Button::new(
            SharedString::from(format!("remove-{fingerprint}")),
            "Remove",
        )
        .icon(Icon::Trash)
        .accessibility_label(format!("Remove {name}"))
        .on_click(cx.listener(move |this, _, _, cx| {
            let key = key.clone();
            this.daemon.update(cx, |daemon, _| {
                daemon.request(FrontendRequest::RemoveAuthorizedKey(key));
            });
        }));
        info_row(style)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().child(name.to_owned()))
                    .child(
                        small_text(style)
                            .mt(px(1.))
                            .text_size(px(11.5))
                            .font_family(mono_font(cx))
                            .truncate()
                            .child(fingerprint.to_owned()),
                    ),
            )
            .child(remove)
            .into_any_element()
    }

    fn set_autostart(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.autostart_error = autostart::set_enabled(enabled).err().map(|e| {
            log::error!("could not change whether to start at login: {e}");
            format!("Could not change this: {e}")
        });
        self.autostart = autostart::is_enabled();
        cx.notify();
    }

    fn render_autostart(&self, style: &PlatformStyle, cx: &mut Context<Self>) -> impl IntoElement {
        const LABEL: &str = "Start at login";
        let this = cx.weak_entity();
        let switch = Switch::new("autostart", self.autostart, LABEL, move |enabled, _, cx| {
            let _ = this.update(cx, |this, cx| this.set_autostart(enabled, cx));
        });
        let place = match cfg!(target_os = "macos") {
            true => "Runs in the menu bar without opening this window.",
            false => "Runs in the system tray without opening this window.",
        };
        let text = small_text(style).mt(px(1.)).child(place);
        let error = self.autostart_error.clone().map(|error| {
            field_error(error, cx)
                .px(px(12.))
                .pb(style.metrics.row_padding + px(3.))
        });
        div()
            .child(
                info_row(style)
                    .child(div().flex_1().min_w_0().child(LABEL).child(text))
                    .child(switch),
            )
            .children(error)
    }

    /// The fingerprint and port that other devices need to know.
    fn render_this_computer(
        &self,
        style: &PlatformStyle,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let daemon = self.daemon.read(cx);
        let port = daemon.port;
        let port_error = daemon.port_error;
        let fingerprint = daemon.fingerprint.clone().map(|fingerprint| {
            let (icon, label) = match self.copied.is_some() {
                true => (Icon::Check, "Copied"),
                false => (Icon::Copy, "Copy fingerprint"),
            };
            let text = fingerprint_text(&fingerprint, cx)
                .mt(px(2.))
                .text_color(style.colors.text_secondary);
            let this = cx.weak_entity();
            let copy = IconButton::new("copy-fingerprint", icon, label, move |_, _, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.copy_fingerprint(fingerprint.clone(), cx);
                });
            });
            let text = div().flex_1().min_w_0().child("Fingerprint").child(text);
            info_row(style).child(text).child(copy)
        });
        let error = port_error.zip(port).map(|(error, port)| {
            div()
                .flex()
                .items_start()
                .gap(px(12.))
                .px(px(12.))
                .pb(style.metrics.row_padding + px(3.))
                .child(field_error(port_error_text(error, port), cx).flex_1())
                .child(
                    Button::new("keep-port", format!("Keep {port}"))
                        .on_click(cx.listener(|this, _, window, cx| this.keep_port(window, cx))),
                )
        });
        let port = info_row(style)
            .child(
                div().flex_1().min_w_0().child("Port").child(
                    small_text(style)
                        .mt(px(1.))
                        .child("Other devices have to use the same one to connect."),
                ),
            )
            .child(div().w(px(84.)).child(
                TextField::new(&self.port, "Port of this computer").error(port_error.is_some()),
            ));
        let line = fingerprint.is_some().then(|| divider(style));
        card(style)
            .children(fingerprint)
            .children(line)
            .child(port)
            .children(error)
            .child(divider(style))
            .child(self.render_autostart(style, cx))
    }

    /// The parts of the page, of which only the list shrinks.
    pub fn render_parts(&self, style: &PlatformStyle, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let authorized = &self.daemon.read(cx).authorized;
        let mut devices: Vec<_> = authorized.clone().into_iter().collect();
        devices.sort_by(|(fp1, name1), (fp2, name2)| (name1, fp1).cmp(&(name2, fp2)));
        let add = (!self.adding).then(|| {
            Button::new("allow-device", "Add fingerprint")
                .icon(Icon::Plus)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.set_adding(true, window, cx);
                }))
        });
        let form = self
            .adding
            .then(|| self.render_form(style, cx).into_any_element());
        let list = match devices.len() {
            0 if self.adding => None,
            0 => Some(
                card(style)
                    .px(px(12.))
                    .py(px(11.))
                    .text_color(style.colors.text_secondary)
                    .child("No devices yet. When a new one tries to connect, you are asked here."),
            ),
            _ => {
                let rows: Vec<_> = devices
                    .iter()
                    .map(|(fingerprint, name)| self.render_device(fingerprint, name, style, cx))
                    .collect();
                let row_height = style.metrics.row_padding * 2. + px(36.);
                Some(scroll_list(
                    "allowed-devices",
                    &self.scroll,
                    rows,
                    row_height,
                    style,
                ))
            }
        };
        let mut parts = vec![
            self.render_this_computer(style, cx).into_any_element(),
            heading("Allowed to control this computer", add, style).into_any_element(),
        ];
        parts.extend(form);
        parts.extend(list.map(|list| list.into_any_element()));
        parts
    }
}

/// Text on the left and a control on the right.
fn info_row(style: &PlatformStyle) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(12.))
        .px(px(12.))
        .py(style.metrics.row_padding)
}

fn port_error_text(error: PortError, current: u16) -> String {
    let reason = match error {
        PortError {
            port: Some(port),
            in_use: true,
        } => format!("Another app is using port {port}."),
        PortError {
            port: Some(port), ..
        } => format!("Port {port} couldn’t be used."),
        PortError { port: None, .. } => "This port couldn’t be used.".into(),
    };
    format!("{reason} Enter a different one. Lan Mouse still uses port {current}.")
}

/// Two lines of equal length, to make comparing easier.
pub fn fingerprint_text(fingerprint: &str, cx: &App) -> Div {
    let bytes: Vec<_> = fingerprint.split(':').collect();
    div()
        .text_size(px(12.))
        .line_height(px(18.))
        .font_family(mono_font(cx))
        .children(bytes.chunks(16).map(|line| div().child(line.join(":"))))
}

fn device_name(text: &str) -> String {
    match text.trim() {
        "" => "Unnamed device".into(),
        name => name.into(),
    }
}

/// Converts to the format used by the daemon, which compares the text exactly.
fn parse_fingerprint(text: &str) -> Option<String> {
    let digits: Vec<char> = text
        .chars()
        .filter(|c| *c != ':' && !c.is_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if digits.len() != 64 || !digits.iter().all(char::is_ascii_hexdigit) {
        return None;
    }
    let bytes: Vec<String> = digits.chunks(2).map(|byte| byte.iter().collect()).collect();
    Some(bytes.join(":"))
}

#[cfg(test)]
mod tests {
    // not a glob: `gpui_kit::test` would replace the standard `#[test]`
    use super::{PortError, parse_fingerprint, port_error_text};

    #[test]
    fn port_errors_name_a_cause_only_if_it_is_known() {
        let text = |port, in_use| port_error_text(PortError { port, in_use }, 4242);
        assert_eq!(
            text(Some(4300), true),
            "Another app is using port 4300. Enter a different one. \
             Lan Mouse still uses port 4242."
        );
        assert!(text(Some(80), false).starts_with("Port 80 couldn’t be used."));
        assert!(!text(None, true).contains("Another app"));
    }

    #[test]
    fn fingerprints_are_normalized() {
        let expected = ["ab"; 32].join(":");
        assert_eq!(parse_fingerprint(&expected), Some(expected.clone()));
        let pasted = format!(" {}\n{} ", "AB".repeat(16), ["Ab"; 16].join(":"));
        assert_eq!(parse_fingerprint(&pasted), Some(expected));
    }

    #[test]
    fn invalid_fingerprints_are_rejected() {
        for invalid in ["", "ab:cd", &"g".repeat(64), &"a".repeat(65)] {
            assert_eq!(parse_fingerprint(invalid), None, "{invalid}");
        }
    }
}
