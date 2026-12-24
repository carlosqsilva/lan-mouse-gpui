use std::time::Duration;

use gpui_kit::component::{
    ActiveTheme, IconName, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
    radio::{Radio, RadioGroup},
    switch::Switch,
};
use gpui_kit::*;
use lan_mouse_ipc::{
    ClientConfig, ClientHandle, ClientState, DEFAULT_PORT, EdgeRange, FrontendRequest,
    PlacementReply, Position,
};

use crate::daemon::Daemon;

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
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let handle = self.handle;
        let label = |text: &'static str| div().w_20().flex_none().text_sm().child(text);
        let field = || div().flex().items_center().gap_2();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                field()
                    .child(label("Hostname"))
                    .child(div().flex_1().child(Input::new(&self.hostname))),
            )
            .child(
                field()
                    .child(label("Port"))
                    .child(div().flex_1().child(Input::new(&self.port))),
            )
            .child(
                field().child(label("Position")).child(
                    RadioGroup::horizontal(("position", handle))
                        .children(POSITIONS.map(|(_, name)| Radio::new(name).label(name)))
                        .selected_index(POSITIONS.iter().position(|(pos, _)| *pos == config.pos))
                        .on_change(cx.listener(move |this, index: &usize, _, cx| {
                            let (pos, _) = POSITIONS[*index];
                            this.use_whole_side(pos, cx);
                        })),
                ),
            )
            .children((!config.range.is_full()).then(|| {
                let pos = config.pos;
                field().child(label("")).child(
                    Button::new(("whole-side", handle))
                        .small()
                        .label("Use whole side")
                        .on_click(cx.listener(move |this, _, _, cx| this.use_whole_side(pos, cx))),
                )
            }))
            .children(
                (state.placement_reply == Some(PlacementReply::Kept)).then(|| {
                    field().child(label("")).child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(cx.theme().warning)
                            .child(
                                "The other computer keeps its own arrangement: \
                             the place is taken there.",
                            ),
                    )
                }),
            )
            .child(
                div().flex().justify_end().child(
                    Button::new(("delete", handle))
                        .danger()
                        .small()
                        .label("Delete")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request(FrontendRequest::Delete(handle), cx);
                        })),
                ),
            )
    }
}

impl Render for ClientRow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let handle = self.handle;
        let Some((config, state)) = self.daemon.read(cx).clients.get(&handle).cloned() else {
            return div();
        };
        let name = device_name(&config);
        let status = ClientStatus::new(&config, &state);
        let theme = cx.theme();
        let status_color = match status {
            ClientStatus::Connected => theme.success,
            ClientStatus::Failed(_) | ClientStatus::EmulationDisabled => theme.danger,
            _ => theme.muted_foreground,
        };
        let icon = match self.expanded {
            true => IconName::ChevronDown,
            false => IconName::ChevronRight,
        };

        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap_3()
            .p_3()
            .border_1()
            .border_color(theme.border)
            .rounded_md()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new(("expand", handle))
                            .ghost()
                            .small()
                            .icon(icon)
                            .aria_expanded(self.expanded)
                            .accessibility_label(format!("Settings of {name}"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.expanded = !this.expanded;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(name.clone()))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(status_color)
                                    .child(status.text(config.pos)),
                            ),
                    )
                    .child(
                        Switch::new(("active", handle))
                            .checked(state.active)
                            .accessibility_label(format!("Use {name}"))
                            .on_change(cx.listener(move |this, active: &bool, _, cx| {
                                this.request(FrontendRequest::Activate(handle, *active), cx);
                            })),
                    ),
            )
            .children(
                self.expanded
                    .then(|| self.render_settings(&config, &state, cx)),
            )
    }
}

pub fn device_name(config: &ClientConfig) -> String {
    match &config.hostname {
        Some(hostname) => hostname.clone(),
        None => "New device".into(),
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ClientStatus {
    Off,
    Resolving,
    NoAddress,
    Failed(String),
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
        } else if let Some(error) = &state.connect_error {
            Self::Failed(error.clone())
        } else {
            Self::Ready
        }
    }

    fn text(&self, pos: Position) -> String {
        match self {
            Self::Off => "Off".into(),
            Self::Resolving => "Looking up the address…".into(),
            Self::NoAddress => "No address found for this hostname".into(),
            // a device that answers is not blocked by macOS
            Self::Failed(error) if cfg!(target_os = "macos") && !error.contains("refused") => {
                format!(
                    "Can't reach this device: {error}. If other apps can, check Local Network \
                 in System Settings → Privacy & Security."
                )
            }
            Self::Failed(error) => format!("Can't reach this device: {error}"),
            Self::EmulationDisabled => {
                "Connected, but the device doesn't accept input (emulation is disabled there)"
                    .into()
            }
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
        ClientConfig, ClientState, ClientStatus, DEFAULT_PORT, parse_hostname, parse_port,
        port_text,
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
        state.active_addr = Some(([192, 168, 0, 2], DEFAULT_PORT).into());
        assert_eq!(status(&state), ClientStatus::EmulationDisabled);
        state.alive = true;
        assert_eq!(status(&state), ClientStatus::Connected);
    }
}
