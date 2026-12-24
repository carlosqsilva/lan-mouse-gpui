//! Which devices may control this computer.

use std::collections::BTreeMap;

use gpui_kit::component::{
    ActiveTheme, Sizable,
    button::{Button, ButtonVariants},
    clipboard::Clipboard,
    input::{Input, InputEvent, InputState},
};
use gpui_kit::*;
use lan_mouse_ipc::{DEFAULT_PORT, FrontendRequest};

use crate::{
    client_row::{parse_port, port_text},
    daemon::Daemon,
};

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
        let theme = cx.theme();
        div()
            .id(SharedString::from(format!("request-{}", self.fingerprint)))
            .flex()
            .flex_col()
            .flex_none()
            .gap_3()
            .p_3()
            .border_1()
            .border_color(theme.warning)
            .rounded_md()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("A new device wants to control this computer"),
            )
            .child(div().text_sm().text_color(theme.muted_foreground).child(
                "Allow it only if this matches the fingerprint shown in Lan Mouse on that device:",
            ))
            .child(fingerprint_text(&self.fingerprint, cx))
            .child(Input::new(&self.name))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("ignore")
                            .small()
                            .label("Ignore")
                            .on_click(cx.listener(|this, _, _, cx| this.ignore(cx))),
                    )
                    .child(
                        Button::new("allow")
                            .primary()
                            .small()
                            .label("Allow")
                            .on_click(cx.listener(|this, _, _, cx| this.allow(cx))),
                    ),
            )
    }
}

/// The requests of all unknown devices.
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
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap_3()
            .children(self.cards.values().cloned())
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
        cx.subscribe_in(&port, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                this.commit_port(window, cx);
            }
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
        };
        this.refresh_port(window, cx);
        this
    }

    /// Shows the port reported by the daemon, except while it is being edited.
    fn refresh_port(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(port) = self.daemon.read(cx).port else {
            return;
        };
        let text = port_text(port);
        self.port.update(cx, |input, cx| {
            if !input.focus_handle(cx).is_focused(window) && input.value() != text {
                input.set_value(text, window, cx);
            }
        });
    }

    fn commit_port(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match parse_port(&self.port.read(cx).value()) {
            Some(port) => self.daemon.update(cx, |daemon, _| {
                if daemon.port != Some(port) {
                    daemon.request(FrontendRequest::ChangePort(port));
                }
            }),
            None => self.refresh_port(window, cx),
        }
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

    fn render_form(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(Input::new(&self.name))
            .child(Input::new(&self.fingerprint))
            .children(self.invalid.then(|| {
                div()
                    .text_sm()
                    .text_color(cx.theme().danger)
                    .child("A fingerprint has 64 digits from 0-9 and a-f.")
            }))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("cancel-allow")
                            .small()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.set_adding(false, window, cx);
                            })),
                    )
                    .child(
                        Button::new("confirm-allow")
                            .primary()
                            .small()
                            .label("Allow device")
                            .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
                    ),
            )
    }

    fn render_device(
        &self,
        fingerprint: &str,
        name: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let key = fingerprint.to_owned();
        div()
            .flex()
            .items_center()
            .gap_2()
            .p_3()
            .border_1()
            .border_color(cx.theme().border)
            .rounded_md()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().child(name.to_owned()))
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_color(cx.theme().muted_foreground)
                            .child(fingerprint.to_owned()),
                    ),
            )
            .child(
                Button::new(SharedString::from(format!("remove-{fingerprint}")))
                    .danger()
                    .small()
                    .label("Remove")
                    .accessibility_label(format!("Remove {name}"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let key = key.clone();
                        this.daemon.update(cx, |daemon, _| {
                            daemon.request(FrontendRequest::RemoveAuthorizedKey(key));
                        });
                    })),
            )
    }
}

impl Render for AllowedDevices {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let daemon = self.daemon.read(cx);
        let own_fingerprint = daemon.fingerprint.clone();
        let port_error = daemon.port_error.clone();
        let mut devices: Vec<_> = daemon.authorized.clone().into_iter().collect();
        devices.sort_by(|(fp1, name1), (fp2, name2)| (name1, fp1).cmp(&(name2, fp2)));
        let muted = cx.theme().muted_foreground;
        let hint = |text: &'static str| div().text_sm().text_color(muted).child(text);
        let heading = |text: &'static str| div().font_weight(FontWeight::SEMIBOLD).child(text);

        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(heading("Allowed to control this computer"))
                    .children((!self.adding).then(|| {
                        Button::new("allow-device")
                            .small()
                            .label("Add fingerprint")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.set_adding(true, window, cx);
                            }))
                    })),
            )
            .children(self.adding.then(|| self.render_form(cx)))
            .children((devices.is_empty() && !self.adding).then(|| {
                hint("No devices yet. When a new one tries to connect, you are asked here.")
            }))
            .children(
                devices
                    .iter()
                    .map(|(fingerprint, name)| self.render_device(fingerprint, name, cx))
                    .collect::<Vec<_>>(),
            )
            .children(own_fingerprint.map(|fingerprint| {
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .pt_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(heading("Fingerprint of this computer"))
                            .child(
                                Clipboard::new("copy-fingerprint")
                                    .value(fingerprint.clone())
                                    .accessibility_label("Copy fingerprint"),
                            ),
                    )
                    .child(fingerprint_text(&fingerprint, cx))
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .pt_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(heading("Port of this computer"))
                            .child(hint("Other devices have to use the same one to connect.")),
                    )
                    .child(
                        div()
                            .w(px(96.))
                            .child(Input::new(&self.port).aria_label("Port of this computer")),
                    ),
            )
            .children(port_error.map(|error| {
                div()
                    .text_sm()
                    .text_color(cx.theme().danger)
                    .child(format!("Could not change the port: {error}"))
            }))
    }
}

/// Two lines of equal length, to make comparing easier.
fn fingerprint_text(fingerprint: &str, cx: &App) -> Div {
    let bytes: Vec<_> = fingerprint.split(':').collect();
    div()
        .text_sm()
        .font_family(cx.theme().mono_font_family.clone())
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
    use super::parse_fingerprint;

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
