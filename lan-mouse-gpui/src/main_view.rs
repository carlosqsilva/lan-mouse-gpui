use std::collections::BTreeMap;

use gpui_kit::component::{
    ActiveTheme, Sizable, Theme,
    alert::Alert,
    button::{Button, ButtonVariants},
};
use gpui_kit::*;
use lan_mouse_ipc::{ClientHandle, Status};

use crate::{
    access::{AllowedDevices, Requests},
    arrangement::{Arrangement, DeviceClicked},
    client_row::ClientRow,
    daemon::Daemon,
};

pub struct MainView {
    daemon: Entity<Daemon>,
    rows: BTreeMap<ClientHandle, Entity<ClientRow>>,
    arrangement: Entity<Arrangement>,
    requests: Entity<Requests>,
    allowed_devices: Entity<AllowedDevices>,
}

impl MainView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Theme::sync_system_appearance(Some(window), cx);
        cx.observe_window_appearance(window, |_, window, cx| {
            Theme::sync_system_appearance(Some(window), cx);
        })
        .detach();

        let daemon = Daemon::global(cx);
        cx.observe_in(&daemon, window, |this, _, window, cx| {
            this.update_rows(window, cx);
        })
        .detach();
        let arrangement = cx.new(Arrangement::new);
        cx.subscribe_in(&arrangement, window, |this, _, event, window, cx| {
            let DeviceClicked(handle) = event;
            if let Some(row) = this.rows.get(handle) {
                row.update(cx, |row, cx| row.edit(window, cx));
            }
        })
        .detach();
        let mut this = Self {
            daemon,
            arrangement,
            rows: Default::default(),
            requests: cx.new(|cx| Requests::new(window, cx)),
            allowed_devices: cx.new(|cx| AllowedDevices::new(window, cx)),
        };
        this.update_rows(window, cx);
        this
    }

    fn update_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handles: Vec<_> = self.daemon.read(cx).clients.keys().copied().collect();
        self.rows.retain(|handle, row| {
            let keep = handles.contains(handle);
            if !keep {
                row.update(cx, |row, _| row.set_removed());
            }
            keep
        });
        for handle in handles {
            match self.rows.get(&handle) {
                Some(row) => row.update(cx, |row, cx| row.refresh(window, cx)),
                None => {
                    let row = cx.new(|cx| ClientRow::new(handle, window, cx));
                    self.rows.insert(handle, row);
                }
            }
        }
        let created = self.daemon.update(cx, |daemon, _| daemon.take_created());
        if let Some(row) = created.and_then(|handle| self.rows.get(&handle)) {
            row.update(cx, |row, cx| row.edit(window, cx));
        }
        cx.notify();
    }

    #[cfg(target_os = "macos")]
    fn accessibility_alert() -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap_2()
            .child(
                Alert::warning(
                    "accessibility",
                    "Turn on Lan Mouse in System Settings → Privacy & Security → Accessibility. \
                     If you started it from a terminal, turn on the terminal instead. \
                     Lan Mouse continues by itself.",
                )
                .title("Lan Mouse needs your permission"),
            )
            .child(
                div().flex().justify_end().child(
                    Button::new("open-settings")
                        .primary()
                        .small()
                        .label("Open System Settings")
                        .on_click(|_, _, _| crate::macos_accessibility::open_settings()),
                ),
            )
    }

    fn disabled_alert(
        &self,
        id: &'static str,
        message: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Alert::warning((id, 0usize), message)),
            )
            .child(
                Button::new(id)
                    .small()
                    .label("Try again")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.daemon.update(cx, |daemon, cx| daemon.retry_input(cx));
                    })),
            )
    }
}

impl Render for MainView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let daemon = self.daemon.read(cx);
        let connected = daemon.is_connected();
        let starting = daemon.starting && !connected;
        let accessibility = daemon.accessibility;
        let capture_disabled = accessibility && daemon.capture == Some(Status::Disabled);
        let emulation_disabled = accessibility && daemon.emulation == Some(Status::Disabled);
        let has_requests = !daemon.requests.is_empty();
        let error = daemon.error.clone();
        let muted = cx.theme().muted_foreground;
        let hint = |text: &'static str| div().text_sm().text_color(muted).child(text);

        let root = div()
            .id("main")
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .size_full()
            .gap_3()
            .p_4()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground);
        #[cfg(target_os = "macos")]
        let root = root.children((!accessibility).then(Self::accessibility_alert));
        if starting {
            return root.child(hint("Starting…"));
        }
        if !connected {
            // it can't do anything without the permission and is started once granted
            return root.children(accessibility.then(|| {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(Alert::warning(
                        "not-running",
                        "Lan Mouse isn't running in the background.",
                    )))
                    .child(
                        Button::new("start")
                            .primary()
                            .small()
                            .label("Start")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.daemon
                                    .update(cx, |daemon, cx| daemon.start_service(cx));
                            })),
                    )
            }));
        }

        root.children(has_requests.then(|| self.requests.clone()))
            .children(error.map(|error| {
                Alert::error("error", error).on_close(cx.listener(|this, _, _, cx| {
                    this.daemon.update(cx, |daemon, cx| {
                        daemon.error = None;
                        cx.notify();
                    });
                }))
            }))
            .children(capture_disabled.then(|| {
                self.disabled_alert(
                    "enable-capture",
                    "Input capture is off: this computer can't control other devices.",
                    cx,
                )
            }))
            .children(emulation_disabled.then(|| {
                self.disabled_alert(
                    "enable-emulation",
                    "Input emulation is off: other devices can't control this computer.",
                    cx,
                )
            }))
            // nothing to arrange yet
            .children((!self.rows.is_empty()).then(|| self.arrangement.clone()))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Devices to control"),
                    )
                    .child(Button::new("add").primary().small().label("Add").on_click(
                        cx.listener(|this, _, _, cx| {
                            this.daemon.update(cx, |daemon, _| daemon.create_client());
                        }),
                    )),
            )
            .children(
                self.rows
                    .is_empty()
                    .then(|| hint("No devices yet. Add the computer you want to control.")),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap_3()
                    .children(self.rows.values().cloned()),
            )
            .child(self.allowed_devices.clone())
    }
}
