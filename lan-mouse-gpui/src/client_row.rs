use std::time::Duration;

use gpui_kit::base::{self, RadioGroup};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;
use lan_mouse_ipc::{
    ClientConfig, ClientHandle, ClientState, DEFAULT_PORT, EdgeRange, FrontendRequest,
    PlacementReply, Position,
};

use crate::{
    access::fingerprint_text,
    controls::{
        Button, ICON, Icon, Marker, Radio, Switch, TextField, field_error, small_text, status_line,
        warning_icon,
    },
    daemon::Daemon,
    style::{PlatformStyle, style},
};

/// The daemon saves its configuration and looks up the address on every
/// change, so wait for a pause instead of sending every key press.
const COMMIT_DELAY: Duration = Duration::from_millis(700);

const POSITIONS: [(Position, &str); 4] = [
    (Position::Left, "Left"),
    (Position::Right, "Right"),
    (Position::Top, "Top"),
    (Position::Bottom, "Bottom"),
];

pub struct ClientRow {
    handle: ClientHandle,
    daemon: Entity<Daemon>,
    hostname: Entity<InputState>,
    port: Entity<InputState>,
    expanded: bool,
    /// the daemon deleted the client and may use the handle for another one
    removed: bool,
    pending_commit: Option<Task<()>>,
}

impl ClientRow {
    pub fn new(handle: ClientHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hostname = cx.new(|cx| InputState::new(window, cx).placeholder("Hostname or IP"));
        let port = cx.new(|cx| InputState::new(window, cx).placeholder(DEFAULT_PORT.to_string()));
        for input in [&hostname, &port] {
            cx.subscribe_in(input, window, |this, _, event, window, cx| {
                match event {
                    InputEvent::Change => {
                        // replaces, and thereby cancels, the previous one
                        this.pending_commit = Some(cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(COMMIT_DELAY).await;
                            let _ = this.update(cx, |this, cx| this.commit(cx));
                        }));
                    }
                    InputEvent::Blur | InputEvent::PressEnter { .. } => {
                        this.commit(cx);
                        this.reset_invalid_port(window, cx);
                    }
                    InputEvent::Focus => {}
                }
            })
            .detach();
        }
        // the window may be closed before that
        cx.on_release(|this, cx| this.commit(cx)).detach();

        let mut this = Self {
            handle,
            daemon: Daemon::global(cx),
            hostname,
            port,
            expanded: false,
            removed: false,
            pending_commit: None,
        };
        this.refresh(window, cx);
        this
    }

    /// Shows the values reported by the daemon, except in an input being edited.
    pub fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((config, _)) = self.daemon.read(cx).clients.get(&self.handle) else {
            return;
        };
        let hostname = config.hostname.clone().unwrap_or_default();
        let port = port_text(config.port);
        for (input, value) in [(&self.hostname, hostname), (&self.port, port)] {
            input.update(cx, |input, cx| {
                if !input.focus_handle(cx).is_focused(window) && input.value() != value {
                    input.set_value(value, window, cx);
                }
            });
        }
        cx.notify();
    }

    pub fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.expanded = true;
        self.hostname
            .update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    pub fn is_open(&self) -> bool {
        self.expanded
    }

    pub fn set_removed(&mut self) {
        self.removed = true;
    }

    fn commit(&mut self, cx: &mut App) {
        self.pending_commit = None;
        if self.removed {
            return;
        }
        let hostname = parse_hostname(&self.hostname.read(cx).value());
        let port = parse_port(&self.port.read(cx).value());
        let handle = self.handle;
        self.daemon.update(cx, |daemon, _| {
            let Some((config, _)) = daemon.clients.get(&handle) else {
                return;
            };
            let hostname_changed = config.hostname != hostname;
            let port = port.filter(|port| config.port != *port);
            if let Some(port) = port {
                daemon.request(FrontendRequest::UpdatePort(handle, port));
            }
            if hostname_changed {
                daemon.request(FrontendRequest::UpdateHostname(handle, hostname));
            }
        });
    }

    fn reset_invalid_port(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if parse_port(&self.port.read(cx).value()).is_some() {
            return;
        }
        if let Some((config, _)) = self.daemon.read(cx).clients.get(&self.handle) {
            let port = port_text(config.port);
            self.port
                .update(cx, |input, cx| input.set_value(port, window, cx));
        }
    }

    fn request(&mut self, request: FrontendRequest, cx: &mut Context<Self>) {
        // e.g. don't connect to the old address; clicks don't blur the input
        self.commit(cx);
        self.daemon.update(cx, |daemon, _| daemon.request(request));
    }

    fn use_whole_side(&mut self, pos: Position, cx: &mut Context<Self>) {
        let request = FrontendRequest::UpdatePlacement(self.handle, pos, EdgeRange::FULL);
        self.request(request, cx);
    }

    fn render_settings(
        &self,
        config: &ClientConfig,
        state: &ClientState,
        status: &ClientStatus,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let handle = self.handle;
        let style = style(cx);
        let metrics = style.metrics;
        let name = device_name(config);
        let row = || div().flex().gap(px(12.));
        let label = |text: &'static str| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_end()
                .w(px(72.))
                .h(metrics.control_height)
                .child(text)
        };
        let field = |text: &'static str| row().child(label(text));
        // aligned with the fields
        let below = || row().child(div().flex_none().w(px(72.)));

        let unknown_name = *status == ClientStatus::NoAddress;
        let hostname = TextField::new(&self.hostname, "Hostname").error(unknown_name);
        let hostname =
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(px(6.))
                .child(hostname)
                .children(unknown_name.then(|| {
                    field_error("Check the spelling, or enter the IP address instead.", cx)
                }));
        let position = RadioGroup::new(("position", handle))
            .flex()
            .items_center()
            .gap(px(14.))
            .h(metrics.control_height)
            .aria_label("Position")
            .children(POSITIONS.map(|(pos, name)| {
                let this = cx.weak_entity();
                Radio::new((name, handle), config.pos == pos, name, move |_, cx| {
                    let _ = this.update(cx, |this, cx| this.use_whole_side(pos, cx));
                })
            }));
        let whole_side = (!config.range.is_full()).then(|| {
            let pos = config.pos;
            below().child(
                Button::new(("whole-side", handle), "Use whole side")
                    .on_click(cx.listener(move |this, _, _, cx| this.use_whole_side(pos, cx))),
            )
        });
        let place_taken = (state.placement_reply == Some(PlacementReply::Kept)).then(|| {
            below().child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(8.))
                    .child(div().pt(px(1.)).child(warning_icon(ICON, &style)))
                    .child(div().flex_1().min_w_0().child(format!(
                        "Another device already has this place on {name}. \
                         That computer keeps its own arrangement."
                    ))),
            )
        });
        let this = cx.weak_entity();
        let clipboard = Switch::new(
            ("clipboard", handle),
            config.clipboard,
            format!("Share copied text and images with {name}"),
            move |enabled, _, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.request(FrontendRequest::UpdateClipboard(handle, enabled), cx);
                });
            },
        );
        let clipboard =
            field("Clipboard").child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(10.))
                    .child(clipboard)
                    .child(small_text(&style).flex_1().min_w_0().child(
                        "Share copied text and images when the cursor moves there and back.",
                    )),
            );
        let delete = Button::new(("delete", handle), "Delete")
            .icon(Icon::Trash)
            .destructive()
            .accessibility_label(format!("Delete {name}"))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.request(FrontendRequest::Delete(handle), cx);
            }));

        div()
            .flex()
            .flex_col()
            .gap(metrics.field_gap)
            .pl(px(12.))
            .pr(px(14.))
            .pt(px(4.))
            .pb(px(12.))
            .children(self.render_advice(status, &name, &style, cx))
            .child(field("Hostname").child(hostname))
            .child(
                field("Port").child(
                    div()
                        .w(px(96.))
                        .child(TextField::new(&self.port, format!("Port of {name}"))),
                ),
            )
            .child(field("Position").child(position))
            .children(whole_side)
            .children(place_taken)
            .child(clipboard)
            .child(div().flex().justify_end().child(delete))
    }

    /// What to do about the status, if it does not say so itself.
    fn render_advice(
        &self,
        status: &ClientStatus,
        name: &str,
        style: &PlatformStyle,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let handle = self.handle;
        let mut button = None;
        let mut details = None;
        let advice = match status {
            ClientStatus::EmulationDisabled => {
                format!(
                    "Input emulation is off there. Open Lan Mouse on {name} and choose Try Again."
                )
            }
            ClientStatus::UnexpectedDevice(fingerprint) => {
                details = Some(fingerprint_text(fingerprint, cx));
                let fingerprint = fingerprint.clone();
                button = Some(
                    Button::new(("trust", handle), "Trust new fingerprint")
                        .accessibility_label(format!("Trust new fingerprint of {name}"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let fingerprint = fingerprint.clone();
                            this.request(
                                FrontendRequest::TrustFingerprint(handle, fingerprint),
                                cx,
                            );
                        })),
                );
                format!(
                    "The fingerprint of {name} changed. That is normal if Lan Mouse was set up \
                     again there. Otherwise, another device may pretend to be {name} to see what \
                     you type. Trust it only if this matches the fingerprint shown in Lan Mouse \
                     on that device:"
                )
            }
            // the device answered, so it is neither off nor blocked
            ClientStatus::Failed(error) if error.contains("refused") => {
                format!("{name} refused the connection. Allow this computer in Lan Mouse there.")
            }
            ClientStatus::Failed(_) => {
                let blocked = match style.is_macos() {
                    true => "If other apps can reach it, turn on Lan Mouse under Local Network.",
                    false => "If other apps can reach it, check the firewall on both computers.",
                };
                #[cfg(target_os = "macos")]
                if style.is_macos() {
                    button = Some(
                        Button::new(("local-network", handle), "Open System Settings").on_click(
                            |_, _, _| crate::macos_accessibility::open_privacy_settings(),
                        ),
                    );
                }
                format!(
                    "No answer. Check that the device is on and Lan Mouse is running there. \
                     {blocked}"
                )
            }
            _ => return None,
        };
        Some(
            div()
                .flex()
                .flex_col()
                .items_start()
                .gap(px(9.))
                // aligned with the name
                .pl(px(28.))
                .pb(px(5.))
                .child(div().w_full().child(advice))
                .children(details)
                .children(button),
        )
    }
}

impl Render for ClientRow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let handle = self.handle;
        let Some((config, state)) = self.daemon.read(cx).clients.get(&handle).cloned() else {
            return div();
        };
        let style = style(cx);
        let PlatformStyle {
            colors, metrics, ..
        } = style;
        let name = device_name(&config);
        let status = ClientStatus::new(&config, &state);
        let status_text = status.text(config.pos);
        let icon = match self.expanded {
            true => Icon::ChevronDown,
            false => Icon::ChevronRight,
        };

        let header = base::Button::new(("expand", handle))
            .accessibility_label(format!("Settings of {name}, {status_text}"))
            .aria_expanded(self.expanded)
            .flex_1()
            .min_w_0()
            .h_full()
            .justify_start()
            .gap(px(12.))
            .pl(px(12.))
            .rounded(metrics.control_radius)
            // the ring is inside of the row, the list would cut it off
            .focus_visible(|this| {
                this.shadow(vec![
                    BoxShadow::new(px(0.), px(0.), colors.focus_ring)
                        .spread_radius(metrics.focus_ring)
                        .inset(),
                ])
            })
            .line_height(metrics.line)
            .child(icon.view(ICON, colors.text_secondary))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().child(name.clone()))
                    .child(status_line(
                        ("status", handle),
                        status.marker(),
                        status_text,
                        cx,
                    )),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.expanded = !this.expanded;
                cx.notify();
            }));
        let this = cx.weak_entity();
        let switch = Switch::new(
            ("active", handle),
            state.active,
            format!("Use {name}"),
            move |active, _, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.request(FrontendRequest::Activate(handle, active), cx);
                });
            },
        );

        div()
            .flex()
            .flex_col()
            .flex_none()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(12.))
                    .h(metrics.device_row_height)
                    .pr(px(14.))
                    .child(header)
                    .child(switch),
            )
            .children(
                self.expanded
                    .then(|| self.render_settings(&config, &state, &status, cx)),
            )
    }
}

pub fn device_name(config: &ClientConfig) -> String {
    match &config.hostname {
        Some(hostname) => hostname.clone(),
        None => "New device".into(),
    }
}

/// Without the part that is the same for all devices, for places where there
/// is little space.
pub fn short_name(config: &ClientConfig) -> String {
    let mut name = device_name(config);
    if let Some(short) = name.strip_suffix(".local").filter(|name| !name.is_empty()) {
        name.truncate(short.len());
    }
    name
}

/// Whether an active device can't be controlled.
pub fn has_problem(config: &ClientConfig, state: &ClientState) -> bool {
    ClientStatus::new(config, state).marker() == Marker::Problem
}

#[derive(Debug, PartialEq, Eq)]
enum ClientStatus {
    Off,
    Resolving,
    NoAddress,
    Failed(String),
    /// a device with this fingerprint answered instead of the known one
    UnexpectedDevice(String),
    EmulationDisabled,
    Connected,
    /// connects once the cursor reaches the screen edge
    Ready,
}

impl ClientStatus {
    fn new(config: &ClientConfig, state: &ClientState) -> Self {
        if !state.active {
            Self::Off
        } else if state.active_addr.is_some() {
            match state.alive {
                true => Self::Connected,
                false => Self::EmulationDisabled,
            }
        } else if state.resolving {
            Self::Resolving
        } else if config.hostname.is_some() && state.ips.is_empty() {
            Self::NoAddress
        } else if let Some(fingerprint) = &state.new_fingerprint {
            Self::UnexpectedDevice(fingerprint.clone())
        } else if let Some(error) = &state.connect_error {
            Self::Failed(error.clone())
        } else {
            Self::Ready
        }
    }

    fn marker(&self) -> Marker {
        match self {
            Self::Connected => Marker::Connected,
            Self::Off | Self::Resolving | Self::Ready => Marker::Idle,
            Self::NoAddress
            | Self::Failed(_)
            | Self::UnexpectedDevice(_)
            | Self::EmulationDisabled => Marker::Problem,
        }
    }

    /// The settings of the device tell what to do about it.
    fn text(&self, pos: Position) -> String {
        match self {
            Self::Off => "Off".into(),
            Self::Resolving => "Looking up the address…".into(),
            Self::NoAddress => "No device found with this name".into(),
            Self::Failed(_) => "Can’t reach this device".into(),
            Self::UnexpectedDevice(_) => "Not connected: its fingerprint changed".into(),
            Self::EmulationDisabled => "Connected, but not accepting input".into(),
            Self::Connected => "Connected".into(),
            Self::Ready => format!("Ready: move the cursor past the {pos} edge"),
        }
    }
}

fn parse_hostname(text: &str) -> Option<String> {
    Some(text.trim()).filter(|s| !s.is_empty()).map(Into::into)
}

/// An empty text is the default port.
pub fn parse_port(text: &str) -> Option<u16> {
    match text.trim() {
        "" => Some(DEFAULT_PORT),
        text => text.parse().ok().filter(|port| *port != 0),
    }
}

pub fn port_text(port: u16) -> String {
    match port {
        DEFAULT_PORT => String::new(),
        port => port.to_string(),
    }
}

#[cfg(test)]
mod tests {
    // not a glob: `gpui_kit::test` would replace the standard `#[test]`
    use super::{
        ClientConfig, ClientState, ClientStatus, DEFAULT_PORT, has_problem, parse_hostname,
        parse_port, port_text, short_name,
    };

    #[test]
    fn ports() {
        assert_eq!(parse_port(""), Some(DEFAULT_PORT));
        assert_eq!(parse_port(" 5000 "), Some(5000));
        for invalid in ["0", "65536", "-1", "abc"] {
            assert_eq!(parse_port(invalid), None, "{invalid}");
        }
        assert_eq!(parse_port(&port_text(DEFAULT_PORT)), Some(DEFAULT_PORT));
        assert_eq!(parse_port(&port_text(5000)), Some(5000));
    }

    #[test]
    fn blank_hostnames_are_unset() {
        assert_eq!(parse_hostname("  "), None);
        assert_eq!(parse_hostname(" laptop "), Some("laptop".into()));
    }

    #[test]
    fn short_names() {
        let name = |hostname: Option<&str>| {
            short_name(&ClientConfig {
                hostname: hostname.map(Into::into),
                ..Default::default()
            })
        };
        assert_eq!(name(Some("laptop.local")), "laptop");
        assert_eq!(name(Some("laptop.example.org")), "laptop.example.org");
        assert_eq!(name(Some(".local")), ".local");
        assert_eq!(name(None), "New device");
    }

    #[test]
    fn only_active_devices_have_problems() {
        let config = ClientConfig {
            hostname: Some("laptop".into()),
            ..Default::default()
        };
        let mut state = ClientState::default();
        assert!(!has_problem(&config, &state));
        state.active = true;
        assert!(has_problem(&config, &state));
        state.ips.insert([192, 168, 0, 2].into());
        assert!(!has_problem(&config, &state));
    }

    #[test]
    fn client_status() {
        let config = ClientConfig {
            hostname: Some("laptop".into()),
            ..Default::default()
        };
        let mut state = ClientState::default();
        let status = |state: &ClientState| ClientStatus::new(&config, state);

        assert_eq!(status(&state), ClientStatus::Off);
        state.active = true;
        assert_eq!(status(&state), ClientStatus::NoAddress);
        state.resolving = true;
        assert_eq!(status(&state), ClientStatus::Resolving);
        state.resolving = false;
        state.ips.insert([192, 168, 0, 2].into());
        assert_eq!(status(&state), ClientStatus::Ready);
        state.connect_error = Some("timed out".into());
        assert_eq!(status(&state), ClientStatus::Failed("timed out".into()));
        state.new_fingerprint = Some("aa:bb".into());
        assert_eq!(
            status(&state),
            ClientStatus::UnexpectedDevice("aa:bb".into())
        );
        assert!(has_problem(&config, &state));
        state.active_addr = Some(([192, 168, 0, 2], DEFAULT_PORT).into());
        assert_eq!(status(&state), ClientStatus::EmulationDisabled);
        state.alive = true;
        assert_eq!(status(&state), ClientStatus::Connected);
    }
}
